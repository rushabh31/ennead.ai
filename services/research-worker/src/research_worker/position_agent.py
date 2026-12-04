"""The paper position agent (Rust design 8A-8C; plan 2026-12-04 D2 b, P1).

On a paper Market run's `run.watch` wake the agent reads the position frame and may send one exit
intent naming a registered policy id (and, for a trim, a fraction from a fixed set). It never
sends a price or a quantity: Rust computes every level and size, checks the frame's generation and
only ever reduces. A refusal or a stale frame (409) drops the intent; it is never retried on the
old frame. Live runs are never touched (the desk answers 403).
"""

import logging
import os
from collections.abc import Callable
from typing import Any, Literal
from uuid import UUID

from pydantic import BaseModel, ConfigDict, Field, model_validator

from research_worker.api_client import ApiError, InternalApi
from research_worker.models import MonitorOutput

log = logging.getLogger(__name__)

# The Rust registry (`execution::exit_registry`); the desk refuses any other id.
Policy = Literal["exit-all/v1", "trim/v1", "tighten-to-breakeven/v1"]
Fraction = Literal[2500, 5000, 7500]

# Fixture drill: `exit-all/v1`, `tighten-to-breakeven/v1`, or `trim/v1:<bp>`. Unset holds.
DRILL = "DESK_POSITION_AGENT_DRILL"


class ExitChoice(BaseModel):
    """What the agent may say: a policy id, an optional trim fraction and a reason. No price."""

    model_config = ConfigDict(extra="forbid", frozen=True)
    policy: Policy
    fraction_bp: Fraction | None = None
    reason: str = Field(min_length=1, max_length=200)

    @model_validator(mode="after")
    def _fraction_only_for_trim(self) -> "ExitChoice":
        if (self.fraction_bp is not None) != (self.policy == "trim/v1"):
            raise ValueError("fraction_bp is set exactly when the policy is trim/v1")
        return self


Chooser = Callable[[dict[str, Any]], ExitChoice | None]


def fixture_choice(frame: dict[str, Any]) -> ExitChoice | None:
    """Deterministic: hold, unless the drill names a policy."""
    drill = os.environ.get(DRILL, "")
    if not drill:
        return None
    policy, _, bp = drill.partition(":")
    try:
        return ExitChoice.model_validate(
            {
                "policy": policy,
                "fraction_bp": int(bp) if bp else None,
                "reason": "Fixture drill: exit policy requested.",
            }
        )
    except ValueError:  # pydantic's ValidationError is a ValueError
        log.warning("%s=%r is not a registered policy: the agent holds", DRILL, drill)
        return None


def choice_from_monitor(output: MonitorOutput) -> ExitChoice | None:
    """The position monitor's requested action as a registered policy; `none` holds."""
    reason = output.explanation.strip()[:200] or "The position monitor asked for it."
    if output.requested_action == "exit_review":
        return ExitChoice(policy="exit-all/v1", reason=reason)
    if output.requested_action == "tighten_protection":
        return ExitChoice(policy="tighten-to-breakeven/v1", reason=reason)
    return None


def intent_key(frame: dict[str, Any], choice: ExitChoice) -> str:
    """One key per (episode, generation, choice): a retried job replays the same receipt."""
    fraction = choice.fraction_bp or 0
    return f"{frame['episode_id']}:{frame['position_generation']}:{choice.policy}:{fraction}"


def manage(
    api: InternalApi, tenant_id: UUID, run_id: UUID, choose: Chooser
) -> dict[str, Any] | None:
    """Read the frame, choose, and send at most one intent. Returns the receipt, or None."""
    try:
        frame = api.get_position_frame(tenant_id, run_id)
    except ApiError as e:
        if e.status >= 500:
            raise  # transient: the job is retried
        log.info("run %s: no position frame (%s %s)", run_id, e.status, e.code)
        return None
    if int(frame.get("held_qty", 0)) < 1:
        return None
    choice = choose(frame)
    if choice is None:
        log.info("run %s: the position agent holds", run_id)
        return None
    body: dict[str, Any] = {
        "policy": choice.policy,
        "fraction_bp": choice.fraction_bp,
        "position_generation": frame["position_generation"],
        "key": intent_key(frame, choice),
        "reason": choice.reason,
    }
    try:
        return api.submit_exit_intent(tenant_id, UUID(str(frame["episode_id"])), body)
    except ApiError as e:
        if e.status >= 500:
            raise
        # refused, stale or not allowed: dropped, never retried on the old frame
        log.info("run %s: exit intent refused (%s %s): %s", run_id, e.status, e.code, e.message)
        return None
