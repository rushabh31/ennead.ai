"""Pending usage: ask for the later billing record and settle the attempt (spec ch. 11).

An attempt whose cost cannot be learned stays pending; it is never settled at zero or guessed.
"""

import logging
from decimal import Decimal
from uuid import UUID

from research_worker.api_client import InternalApi
from research_worker.gateway.base import ProviderError
from research_worker.gateway.providers import HttpAdapter
from research_worker.gateway.registry import Gateway
from research_worker.gateway.usage import wire
from research_worker.models import ModelProfile, PendingUsageAttempt, RunContext, UsageReconcile

log = logging.getLogger(__name__)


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


def _final_cost(
    api: InternalApi, gateway: Gateway, tenant: UUID, attempt: PendingUsageAttempt
) -> Decimal | None:
    if attempt.provider_type == "fixture":
        # the fixture reserves exactly what it reports (design C-08)
        return Decimal(attempt.reserved_usd)
    request_id = attempt.provider_request_id
    if request_id is None or gateway.settings.provider == "fixture":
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


def reconcile_tenant(api: InternalApi, gateway: Gateway, tenant: UUID) -> None:
    for attempt in api.list_pending_usage_attempts(tenant):
        try:
            found = _final_cost(api, gateway, tenant, attempt)
            if found is None:
                continue
            api.reconcile_usage_attempt(
                tenant,
                attempt.attempt_id,
                UsageReconcile(
                    finality="final",
                    cost_usd=format(wire(found), "f"),
                    provider_request_id=attempt.provider_request_id,
                ),
            )
        except Exception as e:
            log.warning("attempt %s stays pending: %s", attempt.attempt_id, e, exc_info=True)
