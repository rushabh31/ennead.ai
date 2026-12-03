"""Run the autonomous team for one research run, against the internal API.

What this adds over `team.py`: the team is built from the run's pinned context (budget from the
mandate's per-run model cap, a goal written from the mandate and snapshot), it keeps its own
checkpoint thread per run, and every ending becomes a server action:

- PROPOSED: the plan reached the server through ApiBackend (already submitted by the tool).
- a pending question: returned to the caller, who resumes with the person's answer.
- anything else: `abstainRun` with a contract reason code, so the run never hangs.

Called from `dispatch.py`, which the job dispatcher (`cli.py`) uses when the team is switched on.
"""

import logging
from collections.abc import Callable
from dataclasses import dataclass, field
from decimal import Decimal
from typing import Any

from langchain_core.runnables import RunnableConfig
from langgraph.checkpoint.base import BaseCheckpointSaver
from langgraph.types import Command

from research_worker.api_client import ApiError, InternalApi
from research_worker.autonomy.backend import ApiBackend, DeskBackend
from research_worker.autonomy.team import Limits, compiled_team, review, start, watch
from research_worker.autonomy.turns import ScriptedTurns, TurnModel
from research_worker.gateway.registry import Gateway
from research_worker.models import RunContext

log = logging.getLogger(__name__)

# a real model's turns take seconds each; the scripted desk keeps the team default
LIVE_DEADLINE_S = 600.0

# team terminal reason -> internal.v1 abstainRun reason_code. The server has no step or turn
# limit code (desk-api internal_trading.rs ReasonCode), so those stay DEADLINE; the message
# keeps the team's own reason.
ABSTAIN_CODE = {
    "STEP_LIMIT": "DEADLINE",
    "TURN_LIMIT": "DEADLINE",
    "DEADLINE": "DEADLINE",
    "BUDGET_EXHAUSTED": "BUDGET_EXHAUSTED",
    "HARD_OBJECTION": "HARD_OBJECTION",
    "STALE_SNAPSHOT": "STALE_SNAPSHOT",
    "NO_ELIGIBLE_SCORE": "NO_ELIGIBLE_SCORE",
    "NO_TRADE": "NO_ELIGIBLE_SCORE",
    "DECLINED_BY_USER": "NO_ELIGIBLE_SCORE",
    "DONE": "NO_ELIGIBLE_SCORE",  # the desk head finished without proposing
    "PROVIDER_OUTAGE": "PROVIDER_OUTAGE",
    "SCHEMA_FAILURE": "SCHEMA_FAILURE",
    "POLICY_REJECTED": "POLICY_REJECTED",
    "TERMS_INVALID": "TERMS_INVALID",
}


@dataclass
class TeamOutcome:
    status: str  # "proposed" | "awaiting_human" | "abstained" | "watched" | "reviewed"
    reason: str | None = None
    message: str = ""
    question: dict[str, Any] | None = None
    plan: dict[str, Any] | None = None
    commentary: list[dict[str, str]] = field(default_factory=list)
    ticket: str | None = None  # a review wake: the text the outcome reviewer wrote, if any


def thread_id(ctx: RunContext) -> str:
    """A thread of its own, so it never collides with the fixed graph's thread for the run."""
    return f"{ctx.run_id}:team"


def limits_for(ctx: RunContext, live: bool = False) -> Limits:
    """Spend is capped by the mandate's per-run model cap, never above the team default."""
    default = Limits()
    cap = Decimal(ctx.mandate.per_run_model_cap)
    # fail closed: a zero (or negative) cap means no model spend at all
    return Limits(
        budget=min(cap, default.budget) if cap > 0 else Decimal(0),
        deadline_s=LIVE_DEADLINE_S if live else default.deadline_s,
    )


def unattended(ctx: RunContext) -> bool:
    """Automatic execution: no person answers the team, so no question pauses a run."""
    return ctx.mandate.authority == "auto_paper"


def goal_for(ctx: RunContext) -> str:
    alone = (
        " No person will answer questions: each takes its safe default at once."
        if unattended(ctx)
        else ""
    )
    return (
        f"Research run {ctx.display_id} in the {ctx.environment} account. "
        f"Snapshot {ctx.snapshot.snapshot_id} is frozen; use only what your tools return. "
        f"Mandate authority: {ctx.mandate.authority}. Score the candidates, size the best one, have the "
        "challenger attack it, then propose one Trade Plan or abstain. You pick the pair and "
        "argue it (thesis, invalidation, cited releases, reason); the desk fills the size, prices "
        "and exits from Rust's sizing and the strategy's exit policy. "
        "Until the server can re-size, only the top-ranked pair with its exact sized terms and "
        "the strategy's exit policy can be submitted." + alone
    )


def waiting(graph: Any, cfg: RunnableConfig) -> dict[str, Any] | None:
    """The question the thread is paused on, if any."""
    for task in graph.get_state(cfg).tasks:
        for i in task.interrupts:
            return dict(i.value)
    return None


def run_team(
    api: InternalApi,
    gateway: Gateway,
    ctx: RunContext,
    model: TurnModel,
    checkpointer: BaseCheckpointSaver,
    *,
    answer: dict[str, Any] | None = None,
    backend: DeskBackend | None = None,
    clock: Callable[[], float] | None = None,
    watching: bool = False,
    reviewing: bool = False,
) -> TeamOutcome:
    """Start the team, or resume it with a person's answer ({"answer": ...} or {"timed_out": True}).

    `watching`: a position-monitor wake on the entry run's thread. It starts with `team.watch`
    (unless a wake is already mid-way, which resumes), and its ending is never an abstain: the
    run already traded, so a terminal like DONE is normal. `reviewing`: the same for the outcome
    reviewer's wake (`team.review`); it returns the review text the reviewer wrote as `ticket`."""
    wake = watching or reviewing
    limits = limits_for(ctx, live=not isinstance(model, ScriptedTurns))
    graph = compiled_team(
        model,
        backend or ApiBackend(api, gateway, ctx),
        checkpointer,
        **({"clock": clock} if clock else {}),
        unattended=unattended(ctx),
    )
    cfg: RunnableConfig = {"configurable": {"thread_id": thread_id(ctx)}}
    saved = graph.get_state(cfg)
    started = bool(saved.values)
    if answer is not None:
        pending = waiting(graph, cfg)
        if pending is None:
            raise RuntimeError(f"run {ctx.run_id} has no question waiting for an answer")
        if answer.get("question_id") != pending.get("question_id"):
            # a stale, duplicate or misrouted reply: keep waiting for the real one
            log.warning("ignored a reply for another question on run %s", ctx.run_id)
            return TeamOutcome(
                "awaiting_human",
                question=pending,
                commentary=list(saved.values.get("commentary") or []),
            )
        out = graph.invoke(Command(resume=answer), cfg)
    elif started and (saved.next or not wake):
        # a retry or restart continues from the checkpoint; it never repeats a paid turn
        out = graph.invoke(None, cfg)
    else:
        now = clock() if clock else None
        if reviewing:
            out = graph.invoke(review("Position closed.", limits, now=now), cfg)
        elif watching:
            out = graph.invoke(watch("Position opened.", limits, now=now), cfg)
        else:
            out = graph.invoke(start(goal_for(ctx), limits, now=now), cfg)

    commentary = list(out.get("commentary") or [])
    question = waiting(graph, cfg)
    if question is not None:
        return TeamOutcome("awaiting_human", question=question, commentary=commentary)

    reason = out.get("terminal") or "DONE"
    message = out.get("terminal_message") or ""
    if wake:
        return TeamOutcome(
            "reviewed" if reviewing else "watched",
            reason=reason,
            message=message,
            plan=out.get("plan"),
            commentary=commentary,
            ticket=out.get("review_ticket") if reviewing else None,
        )
    if reason == "PROPOSED":
        return TeamOutcome(
            "proposed", reason=reason, message=message, plan=out.get("plan"), commentary=commentary
        )

    code = ABSTAIN_CODE.get(reason, "NO_ELIGIBLE_SCORE")
    text = f"{reason}: {message}" if message else reason
    try:
        api.abstain_run(ctx.tenant_id, ctx.run_id, code, text[:500])
    except ApiError as e:
        # the server may already have closed the run
        if e.status not in (409, 422):
            raise
        log.warning("abstain refused for run %s: %s", ctx.run_id, e)
    return TeamOutcome("abstained", reason=code, message=text, commentary=commentary)
