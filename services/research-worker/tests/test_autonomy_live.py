"""build_live_model: every gate, for every provider the team can run on. No network."""

from decimal import Decimal
from typing import Any
from uuid import uuid4

import pytest
from conftest import make_settings
from test_autonomy_backend import make_ctx
from test_autonomy_dispatch import Api

from research_worker.api_client import ApiError
from research_worker.autonomy import dispatch, live
from research_worker.autonomy.metered import MeteredTurns
from research_worker.autonomy.openai_turns import OpenAITurns
from research_worker.autonomy.turns import AnthropicTurns
from research_worker.gateway.base import Tariff
from research_worker.gateway.registry import Gateway
from research_worker.models import ProviderCredential

PRICED = Tariff("v1", Decimal(3), Decimal("0.3"), Decimal("3.75"), Decimal(15))


def ctx_for(provider: str, **over: Any):
    c = make_ctx()
    profiles = [p.model_copy(update={"provider": provider, "model_ref": "m"}) for p in c.profiles]
    return c.model_copy(update={"profiles": profiles, **over})


class Keys(Api):
    def __init__(
        self, ctx, endpoint: str, key: str | None = "k", provider: str = "groq", method="session"
    ):
        super().__init__(ctx)
        self.endpoint, self.key, self.provider, self.method = endpoint, key, provider, method
        self.fetched = 0

    def get_provider_credential(self, tenant_id, provider_id):
        self.fetched += 1
        return ProviderCredential(
            provider_type=self.provider, endpoint=self.endpoint, method=self.method, key=self.key
        )


def build(api: Keys, monkeypatch, egress: str | None = "1", tariff: Any = PRICED):
    if egress is None:
        monkeypatch.delenv("DESK_ALLOW_MODEL_EGRESS", raising=False)
    else:
        monkeypatch.setenv("DESK_ALLOW_MODEL_EGRESS", egress)
    settings = make_settings(provider="live")
    gateway = Gateway(api, settings)  # type: ignore[arg-type]
    monkeypatch.setattr(gateway, "_tariff", lambda profile: tariff)
    return live.build_live_model(api, gateway, settings, api.ctx, 1)  # type: ignore[arg-type]


GROQ = "https://api.groq.com/openai/v1"


def test_groq_builds_a_metered_openai_model_only_with_egress(monkeypatch):
    api = Keys(ctx_for("groq"), GROQ)
    assert build(api, monkeypatch, egress=None) is None
    assert api.fetched == 0  # nothing is fetched before the egress gate
    model = build(api, monkeypatch)
    assert isinstance(model, MeteredTurns) and isinstance(model.inner, OpenAITurns)
    assert model.inner.provider_type == "groq" and model.inner.endpoint == GROQ
    assert model.inner.headers == {"Authorization": "Bearer k"}


def test_the_fixture_provider_never_builds_a_model(monkeypatch):
    monkeypatch.setenv("DESK_ALLOW_MODEL_EGRESS", "1")
    api = Keys(ctx_for("groq"), GROQ)
    gateway = Gateway(api, make_settings())  # type: ignore[arg-type]
    assert live.build_live_model(api, gateway, make_settings(), api.ctx, 1) is None  # type: ignore[arg-type]
    assert api.fetched == 0


def test_dispatch_live_model_is_the_same_builder(monkeypatch):
    monkeypatch.setenv("DESK_ALLOW_MODEL_EGRESS", "1")
    api = Keys(ctx_for("openai"), "https://api.openai.com/v1", provider="openai")
    settings = make_settings(provider="live")
    gateway = Gateway(api, settings)  # type: ignore[arg-type]
    monkeypatch.setattr(gateway, "_tariff", lambda profile: PRICED)
    model = dispatch.live_model(api, gateway, settings, api.ctx, 1)  # type: ignore[arg-type]
    assert isinstance(model, MeteredTurns) and model.inner.provider_type == "openai"  # type: ignore[attr-defined]


def test_anthropic_still_builds_an_anthropic_model(monkeypatch):
    api = Keys(ctx_for("anthropic"), "https://api.anthropic.com", provider="anthropic")
    model = build(api, monkeypatch)
    assert isinstance(model, MeteredTurns) and isinstance(model.inner, AnthropicTurns)


@pytest.mark.parametrize("provider", ["openai", "groq", "openrouter"])
@pytest.mark.parametrize("endpoint", ["http://api.groq.com/openai/v1", "https://evil.example/v1"])
def test_a_key_is_never_sent_to_a_foreign_host_or_over_http(monkeypatch, provider, endpoint):
    api = Keys(ctx_for(provider), endpoint, provider=provider)
    assert build(api, monkeypatch) is None


@pytest.mark.parametrize(
    "provider,endpoint",
    [
        ("openai", "https://api.openai.com/v1"),
        ("groq", "https://api.groq.com/openai/v1"),
        ("openrouter", "https://openrouter.ai/api/v1"),
        ("groq", "http://localhost:9999/v1"),  # a local test host may take the key
    ],
)
def test_a_key_goes_to_the_providers_own_host(monkeypatch, provider, endpoint):
    api = Keys(ctx_for(provider), endpoint, provider=provider)
    model = build(api, monkeypatch)
    assert model is not None and model.inner.endpoint == endpoint  # type: ignore[attr-defined]


def test_a_keyed_provider_without_a_key_or_with_a_bad_one_is_refused(monkeypatch):
    for key in [None, "", "has space", "new\nline"]:
        assert build(Keys(ctx_for("groq"), GROQ, key=key), monkeypatch) is None


def test_the_key_checks_cover_the_credential_endpoint_default(monkeypatch):
    # an empty credential endpoint falls back to the provider's own default
    model = build(Keys(ctx_for("openai"), "", provider="openai"), monkeypatch)
    assert model is not None
    assert model.inner.endpoint == "https://api.openai.com/v1"  # type: ignore[attr-defined]


def test_ollama_is_free_keyless_and_uses_the_v1_surface(monkeypatch):
    api = Keys(ctx_for("ollama"), "http://ollama:11434", key=None, provider="ollama")
    model = build(api, monkeypatch, tariff=None)  # no price table entry
    assert isinstance(model, MeteredTurns) and isinstance(model.inner, OpenAITurns)
    assert model.inner.endpoint == "http://ollama:11434/v1"
    assert model.inner.tariff.output_per_million == 0 and model.inner.headers == {}


def test_an_unpriced_paid_provider_is_refused(monkeypatch):
    assert build(Keys(ctx_for("groq"), GROQ), monkeypatch, tariff=None) is None


def test_custom_needs_an_endpoint_and_a_tariff(monkeypatch):
    local = "http://127.0.0.1:8080/v1"
    assert build(Keys(ctx_for("custom"), "", key=None, provider="custom"), monkeypatch) is None
    assert (
        build(Keys(ctx_for("custom"), local, key=None, provider="custom"), monkeypatch, tariff=None)
        is None
    )
    ok = build(Keys(ctx_for("custom"), local, key=None, provider="custom"), monkeypatch)
    assert ok is not None and ok.inner.endpoint == local  # type: ignore[attr-defined]
    # a custom server holds no default host, so a key goes to local hosts only
    remote = Keys(ctx_for("custom"), "https://llm.example/v1", key="k", provider="custom")
    assert build(remote, monkeypatch) is None


def test_a_non_chat_provider_is_not_driven(monkeypatch):
    assert build(Keys(ctx_for("google"), "https://x", provider="google"), monkeypatch) is None


def test_roles_pinned_to_different_models_are_refused(monkeypatch):
    c = ctx_for("groq")
    mixed = [
        p.model_copy(update={"model_ref": "other"}) if p.role == "challenger" else p
        for p in c.profiles
    ]
    assert build(Keys(c.model_copy(update={"profiles": mixed}), GROQ), monkeypatch) is None
    mixed = [
        p.model_copy(update={"provider": "openai"}) if p.role == "challenger" else p
        for p in c.profiles
    ]
    assert build(Keys(c.model_copy(update={"profiles": mixed}), GROQ), monkeypatch) is None


def test_no_credential_falls_back(monkeypatch):
    class NoKey(Keys):
        def get_provider_credential(self, tenant_id, provider_id):
            raise ApiError(404, "NO_CREDENTIAL", "none stored")

    assert build(NoKey(ctx_for("groq"), GROQ), monkeypatch) is None


def test_key_may_go_to_per_provider():
    assert live.key_may_go_to("https://api.groq.com/openai/v1", "groq")
    assert not live.key_may_go_to("https://api.openai.com/v1", "groq")
    assert not live.key_may_go_to("http://api.openai.com/v1", "openai")
    assert live.key_may_go_to("http://localhost:1/v1", "custom")
    assert not live.key_may_go_to("https://x.example", "custom")
    assert not live.key_may_go_to("https://x.example", "nope")
    assert dispatch.key_may_go_to("https://api.anthropic.com")
    assert not dispatch.key_may_go_to("http://api.anthropic.com")


def test_a_keyless_endpoint_must_be_a_local_host(monkeypatch):
    for provider, endpoint in [
        ("ollama", "https://llm.example"),
        ("custom", "http://10.0.0.5:8080/v1"),
    ]:
        api = Keys(ctx_for(provider), endpoint, key=None, provider=provider)
        assert build(api, monkeypatch) is None
    local = Keys(ctx_for("custom"), "http://localhost:8080/v1", key=None, provider="custom")
    assert build(local, monkeypatch) is not None


def test_roles_with_the_same_model_name_but_another_provider_row_are_refused(monkeypatch):
    c = ctx_for("groq")
    other = [
        p.model_copy(update={"provider_id": uuid4()}) if p.role == "challenger" else p
        for p in c.profiles
    ]
    api = Keys(c.model_copy(update={"profiles": other}), GROQ)
    assert build(api, monkeypatch) is None
    assert api.fetched == 0  # the coordinator's credential is never fetched for it


def test_a_vault_key_comes_from_the_mounted_secret_as_in_the_gateway(monkeypatch):
    """The desk API holds only a vault reference, never the key: the real Groq run fell back."""
    api = Keys(ctx_for("groq"), GROQ, key=None, method="vault")
    monkeypatch.delenv("DESK_MODEL_KEY_GROQ", raising=False)
    assert build(api, monkeypatch) is None
    monkeypatch.setenv("DESK_MODEL_KEY_GROQ", "mounted")
    model = build(api, monkeypatch)
    assert isinstance(model, MeteredTurns)
    assert model.inner.headers == {"Authorization": "Bearer mounted"}
