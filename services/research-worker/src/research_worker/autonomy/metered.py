"""Meter every autonomous model turn through the desk's usage endpoints.

Per turn, modelled on `gateway/registry.py`: reserve the worst case (`reserve_usage`), record an
attempt before the call (`start_usage_attempt`), then settle it (`settle_usage_attempt`): `final`
with the provider's raw usage, `failed_unbilled` when the provider refused or was never reached,
`pending` when the outcome is unknown (timeout, unreadable reply, any other failure). The logical
invocation id is `<role>:<frame id>:<turn number>`, so a frame's turns never collide. Attempt
numbers are `(lease_epoch - 1) * 100 + sequence`, so a replay under a new lease epoch cannot
repeat one (the server returns the existing attempt for a repeated invocation and number).

What this does and does not enforce:
- Enforced by the desk API (server side): the reservation is refused (BUDGET_EXHAUSTED,
  PROFILE_REVOKED, FORBIDDEN) when the mandate's budgets or the pinned profile do not allow it, and
  the attempt and its settled usage are recorded against the run, so spend is visible and counted.
- Enforced in this process only: the per-call cap and the remaining run budget (the model refuses a
  call whose worst case cannot fit), and the team's own limits. They are not tamper-proof against
  a compromised worker.
- Not enforced anywhere: the provider is never told a hard spend limit, and the token estimate that
  sizes the worst case is a heuristic, so a real call can cost more than the reservation. Settle
  records what was actually billed; the overrun is visible, not prevented. If the settle call
  itself fails, the turn is kept (never repeated, never paid twice) and the attempt stays pending
  with its reservation held; the failure is logged.
- A crash between start and settle leaves a pending attempt; reconciliation is the server's job.
"""

import hashlib
import json
import logging
import time
from collections.abc import Callable
from datetime import UTC, datetime
from decimal import Decimal
from typing import Any

from research_worker.api_client import ApiError, InternalApi
from research_worker.autonomy.turns import SpendRefused, Turn, TurnModel, anthropic_usage
from research_worker.gateway.base import ProviderError, ProviderTimeout
from research_worker.gateway.usage import wire
from research_worker.models import (
    ModelProfile,
    NormalizedUsagePayload,
    RunContext,
    UsageAttemptStart,
    UsageSettle,
)

log = logging.getLogger(__name__)

ATTEMPTS_PER_LEASE = 100  # as gateway/registry.py
COUNTS = ("uncached_input", "cached_input", "cache_write", "output")
SPEND_REFUSALS = ("BUDGET_EXHAUSTED", "PROFILE_REVOKED", "FORBIDDEN")


def digest(value: Any) -> str:
    return hashlib.sha256(json.dumps(value, sort_keys=True, default=str).encode()).hexdigest()


class MeteredTurns:
    def __init__(
        self,
        inner: TurnModel,
        api: InternalApi,
        ctx: RunContext,
        role_profile_lookup: Callable[[str], ModelProfile],
        lease_epoch: int = 1,
    ):
        self.inner, self.api, self.ctx, self.lookup = inner, api, ctx, role_profile_lookup
        self.lease_epoch = lease_epoch
        self.frame_id = ""
        self.remaining_budget: Decimal | None = None
        self._sequence: dict[str, int] = {}

    def prepare(self, frame_id: str = "", remaining_budget: Decimal | None = None) -> None:
        self.frame_id, self.remaining_budget = frame_id, remaining_budget
        inner_prepare = getattr(self.inner, "prepare", None)
        if inner_prepare is not None:
            inner_prepare(frame_id=frame_id, remaining_budget=remaining_budget)

    def max_cost(self, profile: ModelProfile) -> Decimal:
        caps = [profile.budget.max_call, self.ctx.mandate.per_call_model_cap]
        if self.remaining_budget is not None:
            caps.append(self.remaining_budget)
        return min(Decimal(c) for c in caps)

    def next_turn(self, role: str, messages: list[dict], tools: list[dict], step: int) -> Turn:
        ctx = self.ctx
        try:
            profile = self.lookup(role)
        except (KeyError, LookupError) as e:
            raise SpendRefused(f"no pinned model profile for {role}") from e
        invocation = f"{role}:{self.frame_id}:{step + 1}"
        max_cost = self.max_cost(profile)
        if max_cost <= 0:
            raise SpendRefused("no budget left for this call")
        # the provider's own worst-case check must stay inside this call's reservation
        inner_prepare = getattr(self.inner, "prepare", None)
        if inner_prepare is not None:
            inner_prepare(frame_id=self.frame_id, remaining_budget=max_cost)
        try:
            reservation = self.api.reserve_usage(
                ctx.tenant_id, ctx.run_id, role, invocation, wire(max_cost)
            )
        except ApiError as e:
            raise _refusal(e) from e
        sequence = self._sequence.get(invocation, 0) + 1
        self._sequence[invocation] = sequence
        attempt_no = (self.lease_epoch - 1) * ATTEMPTS_PER_LEASE + sequence
        provider_type = getattr(self.inner, "provider_type", "anthropic")
        start = UsageAttemptStart(
            reservation_id=reservation["reservation_id"],
            run_id=ctx.run_id,
            role=profile.role,
            logical_invocation=invocation,
            attempt_no=attempt_no,
            provider_type=provider_type,
            route="primary",
            requested_model=profile.model_ref,
            profile_id=profile.profile_id,
            profile_revision=profile.revision,
            prompt_digest=digest(messages),
            context_digest=digest(str(ctx.snapshot.snapshot_id)),
            included_source_ids=[],
            excluded_source_ids=[],
            requested_at=datetime.now(UTC),
            is_fixture=provider_type == "fixture",
        )
        try:
            attempt_id = self.api.start_usage_attempt(ctx.tenant_id, start)
        except ApiError as e:
            raise _refusal(e) from e
        began = time.monotonic()
        try:
            turn = self.inner.next_turn(role, messages, tools, step)
        except ProviderTimeout as e:
            finality = "failed_unbilled" if e.billed is False else "pending"
            self._settle(attempt_id, UsageSettle(finality=finality, raw_usage=None))
            raise
        except ProviderError as e:
            # unknown billing is never booked as zero: only a certain "not run" is unbilled
            finality = "failed_unbilled" if e.billed is False else "pending"
            self._settle(attempt_id, UsageSettle(finality=finality, raw_usage=None))
            raise
        except Exception:
            # unknown outcome: keep the reservation
            self._settle(attempt_id, UsageSettle(finality="pending", raw_usage=None))
            raise
        latency = int((time.monotonic() - began) * 1000)
        try:
            settle = self._usage(provider_type, turn, latency)
        except Exception:
            # the provider was paid: settle it as unknown, never raise and repeat the turn
            log.exception("could not normalise usage for attempt %s", attempt_id)
            settle = UsageSettle(finality="pending", raw_usage=None)
        self._settle(attempt_id, settle)
        return turn

    def _usage(self, provider_type: str, turn: Turn, latency_ms: int) -> UsageSettle:
        fields: dict[str, Any] = {
            "raw_usage": turn.usage,
            "provider_request_id": turn.request_id,
            "resolved_model": turn.resolved_model,
            "observed_latency_ms": latency_ms,
        }
        if provider_type == "fixture":
            fields["reported_cost"] = wire(turn.cost)
            return UsageSettle(finality="final", **fields)
        if not turn.usage:
            return UsageSettle(finality="pending", **fields)  # unknown billing is never zero
        try:
            counts = turn.usage
            if counts.get("input_tokens") is None or counts.get("output_tokens") is None:
                raise ValueError("the prompt or completion count is missing")
            usage = anthropic_usage(counts)
            if min(vars(usage)[k] for k in COUNTS) < 0 or turn.cost < 0:
                raise ValueError("a negative count or cost")
            payload = NormalizedUsagePayload(**vars(usage))
        except (KeyError, TypeError, ValueError):
            return UsageSettle(finality="pending", **fields)
        fields["normalized"] = payload
        fields["estimated_cost"] = wire(turn.cost)
        tariff = getattr(self.inner, "tariff", None)
        if tariff is not None:
            fields["price_table_version"] = tariff.price_table_version
        return UsageSettle(finality="final", **fields)

    def _settle(self, attempt_id: Any, settle: UsageSettle) -> None:
        try:
            self.api.settle_usage_attempt(self.ctx.tenant_id, attempt_id, settle)
        except ApiError:
            # The attempt stays as it is server-side (in flight, its reservation held). The desk
            # lists an attempt left in flight for 15 minutes with the pending ones, and the
            # reconciler caps it at its reserved upper bound: never zero, never for ever.
            log.exception("could not settle usage attempt %s", attempt_id)


def _refusal(error: ApiError) -> Exception:
    if error.code in SPEND_REFUSALS:
        return SpendRefused(f"the desk refused the spend: {error.code}")
    return error
