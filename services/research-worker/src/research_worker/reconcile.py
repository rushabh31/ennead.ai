"""Pending usage: ask for the later billing record and settle the attempt (spec ch. 11).

An attempt whose cost cannot be learned is never settled at zero or guessed. It does not stay
pending for ever either (R-F F10): a pending attempt keeps its run's receipt provisional and its
whole reservation counted against the run, day and role budgets. When the billing record cannot
be had (the provider has no cost lookup, or there is no request id to look up) or the lookup has
found nothing for `GRACE_S`, the desk settles the attempt as final at its reserved `max_cost`,
marked as an upper-bound estimate. A real figure that arrives later still corrects it.

The desk also lists attempts left `in_flight` for more than 15 minutes (a crash between start and
settle, a settle that failed). They arrive here like pending ones, with no request id, and are
settled the same way: at the reserved upper bound, never as unbilled.
"""

import logging
from collections.abc import Callable
from datetime import UTC
from decimal import Decimal
from uuid import UUID

from research_worker.api_client import InternalApi
from research_worker.gateway.base import ProviderError
from research_worker.gateway.providers import ADAPTERS, HttpAdapter
from research_worker.gateway.registry import Gateway
from research_worker.gateway.usage import wire
from research_worker.models import (
    ModelProfile,
    PendingUsageAttempt,
    RunContext,
    UsageReconcile,
    UsageSettle,
)

log = logging.getLogger(__name__)

# how long a provider that has a cost lookup may take to publish the billing record
GRACE_S = 15 * 60.0


def _routes(ctx: RunContext, provider_type: str) -> list[ModelProfile]:
    """One pinned route per provider connection of this type, fallbacks included."""
    found: dict[UUID, ModelProfile] = {}
    for profile in ctx.profiles:
        if profile.provider == provider_type:
            found.setdefault(profile.provider_id, profile)
    for profile in ctx.profiles:
        for fallback in profile.fallback_routes:
            if fallback.provider_type == provider_type:
                found.setdefault(
                    fallback.provider_id,
                    profile.model_copy(
                        update={
                            "provider": provider_type,
                            "provider_id": fallback.provider_id,
                            "endpoint": fallback.endpoint,
                            "credential_method": None,
                            "secret_ref": None,
                        }
                    ),
                )
    return list(found.values())


def has_lookup(attempt: PendingUsageAttempt) -> bool:
    """Whether a billing record of this attempt can ever be asked for: the provider type has a
    cost lookup and the attempt has the request id to look up (a timeout has none)."""
    adapter = ADAPTERS.get(attempt.provider_type)
    if adapter is None or attempt.provider_request_id is None:
        return False
    return adapter.lookup_cost is not HttpAdapter.lookup_cost


def _final_cost(
    api: InternalApi, gateway: Gateway, tenant: UUID, attempt: PendingUsageAttempt
) -> Decimal | None:
    if attempt.provider_type == "fixture":
        # the fixture reserves exactly what it reports (design C-08)
        return Decimal(attempt.reserved_usd)
    request_id = attempt.provider_request_id
    if request_id is None or gateway.settings.provider == "fixture" or not has_lookup(attempt):
        return None
    ctx = api.get_run_context(tenant, attempt.run_id)
    for route in _routes(ctx, attempt.provider_type):
        try:
            _, adapter = gateway.connect(tenant, route)
        except ProviderError:
            continue
        if isinstance(adapter, HttpAdapter):
            found = adapter.lookup_cost(request_id)
            if found is not None:
                return found
    return None


def _cap_due(attempt: PendingUsageAttempt, now: float) -> bool:
    """Whether a pending attempt with no billing record is settled at its upper bound now."""
    if not has_lookup(attempt):
        return True
    if attempt.requested_at is None:
        return False  # an older desk: the age is unknown, so it waits
    requested = attempt.requested_at
    if requested.tzinfo is None:
        requested = requested.replace(tzinfo=UTC)
    return now - requested.timestamp() >= GRACE_S


def reconcile_tenant(
    api: InternalApi,
    gateway: Gateway,
    tenant: UUID,
    clock: Callable[[], float] | None = None,
) -> None:
    clock = clock or gateway.clock
    for attempt in api.list_pending_usage_attempts(tenant):
        try:
            found = _final_cost(api, gateway, tenant, attempt)
            if found is not None:
                api.reconcile_usage_attempt(
                    tenant,
                    attempt.attempt_id,
                    UsageReconcile(
                        finality="final",
                        cost_usd=format(wire(found), "f"),
                        provider_request_id=attempt.provider_request_id,
                    ),
                )
            elif attempt.cost_basis is None and _cap_due(attempt, clock()):
                log.warning(
                    "attempt %s (%s): the billing cannot be learned; settled at its reserved "
                    "upper bound of %s USD",
                    attempt.attempt_id,
                    attempt.provider_type,
                    attempt.reserved_usd,
                )
                api.settle_usage_attempt(
                    tenant,
                    attempt.attempt_id,
                    UsageSettle(
                        finality="final",
                        raw_usage=None,
                        provider_request_id=attempt.provider_request_id,
                        cost_basis="upper_bound",
                    ),
                )
        except Exception as e:
            log.warning("attempt %s stays pending: %s", attempt.attempt_id, e, exc_info=True)
