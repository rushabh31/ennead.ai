"""Build the real, metered model for the autonomous team, for any supported provider.

Every gate fails closed to None (the caller then runs the fixed graph):
1. `provider != fixture` and DESK_ALLOW_MODEL_EGRESS=1, checked before any credential fetch.
2. Every role pins the same (provider, provider_id, model_ref) as the coordinator, and it is a provider the
   team can drive (anthropic, or an OpenAI-compatible one).
3. A tariff exists. The one exception is ollama, which the gateway already treats as free.
4. The credential can be fetched.
5. The key may only go to that provider's own default host over https, or to a local host. A
   keyless local provider (ollama, custom) needs no key.
"""

import logging
import os
from decimal import Decimal

import httpx

from research_worker.api_client import ApiError, InternalApi
from research_worker.autonomy.metered import MeteredTurns
from research_worker.autonomy.openai_turns import OpenAITurns
from research_worker.autonomy.turns import EGRESS_ENV, AnthropicTurns, EgressDisabled, TurnModel
from research_worker.config import Settings
from research_worker.gateway.base import Tariff
from research_worker.gateway.providers import ADAPTERS, LOCAL_HOSTS, key_for
from research_worker.gateway.registry import Gateway
from research_worker.models import ModelProfile, RunContext

log = logging.getLogger(__name__)

OPENAI_COMPATIBLE = ("openai", "groq", "openrouter", "ollama", "custom")
KEYLESS = frozenset({"ollama", "custom"})  # as the gateway's `needs_key = False`
FREE = frozenset({"ollama"})  # local inference: the gateway reports its cost as zero
FREE_TARIFF = Tariff("local-free", Decimal(0), Decimal(0), Decimal(0), Decimal(0))


def default_endpoint(provider: str) -> str:
    """The provider's own base URL: what the key may go to. Custom has none."""
    base = ADAPTERS[provider].default_endpoint
    return f"{base}/v1" if provider == "ollama" else base


def key_may_go_to(endpoint: str, provider: str = "anthropic") -> bool:
    """A key goes to the provider's own host over https, or to a local host. Nowhere else."""
    adapter = ADAPTERS.get(provider)
    if adapter is None:
        return False
    try:
        url = httpx.URL(endpoint)
        default = httpx.URL(adapter.default_endpoint).host if adapter.default_endpoint else ""
    except httpx.InvalidURL:
        return False
    if url.host in LOCAL_HOSTS:
        return True
    return bool(default) and url.host == default and url.scheme == "https"


def chat_endpoint(provider: str, configured: str | None) -> str:
    base = (configured or "").rstrip("/") or (
        default_endpoint(provider) if provider != "custom" else ""
    )
    if provider == "ollama" and base and not base.endswith("/v1"):
        base += "/v1"  # ollama's chat-completions surface
    return base


def build_live_model(
    api: InternalApi, gateway: Gateway, settings: Settings, ctx: RunContext, lease_epoch: int
) -> TurnModel | None:
    """One pinned model for the whole team, metered. None unless every condition holds;
    nothing is fetched before the egress gate."""
    if settings.provider == "fixture" or os.environ.get(EGRESS_ENV) != "1":
        return None
    profiles: dict[str, ModelProfile] = {str(p.role): p for p in ctx.profiles}
    head = profiles.get("coordinator")
    if head is None or (head.provider != "anthropic" and head.provider not in OPENAI_COMPATIBLE):
        return None
    # one model serves every role, so usage is recorded against the model that was called
    if any(
        (p.provider, p.model_ref, p.provider_id)
        != (head.provider, head.model_ref, head.provider_id)
        for p in profiles.values()
    ):
        log.warning("run %s: roles pin different models; the team needs one", ctx.run_id)
        return None
    tariff = gateway._tariff(head)
    if tariff is None and head.provider in FREE:
        tariff = FREE_TARIFF
    if tariff is None:
        return None
    try:
        credential = api.get_provider_credential(ctx.tenant_id, head.provider_id)
    except ApiError as e:
        log.warning("run %s: no credential for the team model (%s)", ctx.run_id, e)
        return None
    provider = head.provider
    endpoint = (
        (credential.endpoint or "https://api.anthropic.com")
        if provider == "anthropic"
        else chat_endpoint(provider, credential.endpoint)
    )
    key = key_for(provider, credential, None) or ""  # the gateway's rule: vault keys are mounted
    if not endpoint or not endpoint.startswith(("https://", "http://")):
        log.warning("run %s: the team model has no usable endpoint", ctx.run_id)
        return None
    keyed = bool(key) or provider not in KEYLESS
    if not keyed:
        # a keyless model is a local model: never a remote host
        try:
            local = httpx.URL(endpoint).host in LOCAL_HOSTS
        except httpx.InvalidURL:
            local = False
        if not local:
            log.warning("run %s: a keyless team model must be on a local host", ctx.run_id)
            return None
    if keyed and not (
        key and all("!" <= c <= "~" for c in key) and key_may_go_to(endpoint, provider)
    ):
        log.warning("run %s: the team model's key or endpoint is not usable", ctx.run_id)
        return None
    cap = Decimal(ctx.mandate.per_call_model_cap)
    try:
        inner: TurnModel
        if provider == "anthropic":
            inner = AnthropicTurns(
                head.model_ref, key, tariff=tariff, per_call_cap=cap, endpoint=endpoint,
                provider="live",
            )  # fmt: skip
        else:
            inner = OpenAITurns(
                head.model_ref, key, tariff=tariff, per_call_cap=cap, endpoint=endpoint,
                provider="live", provider_type=provider,
            )  # fmt: skip
    except (EgressDisabled, ValueError) as e:
        log.warning("run %s: no live team model (%s)", ctx.run_id, e)
        return None

    def lookup(role: str) -> ModelProfile:
        return profiles[role]

    return MeteredTurns(inner, api, ctx, lookup, lease_epoch=lease_epoch)
