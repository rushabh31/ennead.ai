"""Usage cost, provider request shapes and normalization on hand-authored recordings."""

import json
import uuid
from decimal import Decimal
from pathlib import Path

import httpx
import pytest
import respx
from conftest import ROOT, make_settings, profile

from research_worker.gateway.base import (
    ModelRequest,
    NormalizedUsage,
    ProviderError,
    ProviderTimeout,
    Tariff,
)
from research_worker.gateway.providers import ADAPTERS
from research_worker.gateway.registry import adapter_for
from research_worker.gateway.usage import cost
from research_worker.models import ModelProfile

RECORDINGS = Path(__file__).parent / "recordings"
SCHEMA = {
    "type": "object",
    "properties": {"ok": {"$ref": "#/$defs/Flag"}},
    "required": ["ok"],
    "additionalProperties": False,
    "$defs": {"Flag": {"type": "boolean"}},
}
ROUTES = {
    "openai": ("https://api.openai.com/v1", "https://api.openai.com/v1/responses", "effort", "low"),
    "anthropic": (
        "https://api.anthropic.com",
        "https://api.anthropic.com/v1/messages",
        "adaptive",
        "low",
    ),
    "google": (
        "https://generativelanguage.googleapis.com",
        "https://generativelanguage.googleapis.com/v1beta/models/rec-model:generateContent",
        "tokens",
        "1024",
    ),
    "openrouter": (
        "https://openrouter.ai/api/v1",
        "https://openrouter.ai/api/v1/chat/completions",
        "effort",
        "low",
    ),
    "ollama": ("http://ollama:11434", "http://ollama:11434/api/chat", "toggle", "enabled"),
    "groq": (
        "https://api.groq.com/openai/v1",
        "https://api.groq.com/openai/v1/chat/completions",
        "effort",
        "low",
    ),
    # a custom endpoint may receive a key only on a local host
    "custom": ("https://localhost/v1", "https://localhost/v1/chat/completions", "none", "default"),
}


def make_profile(provider: str, kind: str | None = None, value: str | None = None) -> ModelProfile:
    endpoint, _, default_kind, default_value = ROUTES[provider]
    return ModelProfile.model_validate(
        profile(
            "challenger",
            provider=provider,
            endpoint=endpoint,
            credential_method="vault",
            secret_ref="vault:test",
            model_ref="rec-model",
            reasoning={"kind": kind or default_kind, "value": value or default_value},
        )
    )


def request() -> ModelRequest:
    return ModelRequest(
        model="rec-model",
        messages=[{"role": "system", "content": "sys"}, {"role": "user", "content": "hello"}],
        role="challenger",
        max_output_tokens=500,
        reasoning=None,
        response_schema=SCHEMA,
    )


def recording(provider: str) -> dict:
    return json.loads((RECORDINGS / provider / "success.json").read_text())


def test_usage_cost_matches_vector():
    vector = json.loads((ROOT / "contracts/test-vectors/numeric.json").read_text())["usage_cost"]
    tariff = Tariff(
        price_table_version=vector["tariff"]["price_table_version"],
        **{k: Decimal(v) for k, v in vector["tariff"].items() if k.endswith("_per_million")},
    )
    usage = NormalizedUsage(4000, 1000, 0, 900, 300, "subset")
    assert cost(usage, tariff) == Decimal(vector["expect_cost"]) == Decimal("0.0157")


def test_separate_reasoning_is_billed():
    tariff = Tariff("v", Decimal(2), Decimal(0), Decimal(0), Decimal(8), Decimal(10))
    assert cost(NormalizedUsage(0, 0, 0, 0, 1_000_000, "separate"), tariff) == Decimal(10)


@pytest.mark.parametrize("provider", sorted(ROUTES))
def test_adapter_request_and_normalized_usage(provider, monkeypatch):
    monkeypatch.setenv(f"DESK_MODEL_KEY_{provider.upper()}", "k-123")
    monkeypatch.setenv("DESK_ALLOW_MODEL_EGRESS", "1")
    p = make_profile(provider)
    adapter = adapter_for(p, make_settings(provider="live"), {})
    assert isinstance(adapter, ADAPTERS[provider])
    assert adapter.validate(p) == []
    rec = recording(provider)
    with respx.mock() as router:
        route = router.post(ROUTES[provider][1]).mock(
            return_value=httpx.Response(200, json=rec["response"])
        )
        req = request()
        req.reasoning = p.reasoning
        result = adapter.invoke(req, uuid.uuid4())
    sent = json.loads(route.calls[0].request.content)
    assert result.parsed == {"ok": True}
    assert result.finality == "final"
    assert result.raw_usage
    n = adapter.normalize_usage(result.raw_usage)
    assert vars(n) == rec["expected_normalized"]

    if provider == "openai":
        assert sent["reasoning"] == {"effort": "low"}
        assert sent["max_output_tokens"] == 500
        assert sent["text"]["format"]["type"] == "json_schema"
    elif provider == "anthropic":
        assert sent["max_tokens"] == 500
        assert sent["thinking"] == {"type": "adaptive"}
        assert sent["output_config"]["effort"] == "low"
        assert sent["system"] == "sys"
        assert route.calls[0].request.headers["x-api-key"] == "k-123"
    elif provider == "google":
        config = sent["generationConfig"]
        assert config["thinkingConfig"] == {"thinkingBudget": 1024}
        # Gemini's schema dialect has no $ref / additionalProperties.
        assert config["responseSchema"] == {
            "type": "object",
            "properties": {"ok": {"type": "boolean"}},
            "required": ["ok"],
        }
    elif provider == "openrouter":
        assert sent["reasoning"] == {"effort": "low"}
        assert sent["provider"] == {"allow_fallbacks": False}
        assert sent["usage"] == {"include": True}
        assert result.resolved_model == "rec-vendor/rec-model-used"
    elif provider == "ollama":
        assert sent["think"] is True and sent["stream"] is False
        assert sent["format"] == SCHEMA
    elif provider == "groq":
        # R-F F3: the recording's model is not one known to accept `reasoning_effort`
        # (tests/test_round3_models.py covers the models that are).
        assert "reasoning_effort" not in sent
        assert sent["max_completion_tokens"] and "max_tokens" not in sent
    else:
        assert sent["messages"][0]["role"] == "system"
    assert "k-123" not in json.dumps(sent)


@pytest.mark.parametrize(
    ("provider", "kind", "value"),
    [
        ("openai", "tokens", "1000"),
        ("openai", "effort", "extreme"),
        ("google", "tokens", "99999"),
        ("ollama", "effort", "low"),
    ],
)
def test_unsupported_setting_is_rejected(provider, kind, value):
    p = make_profile(provider, kind, value)
    adapter = adapter_for(p, make_settings(provider="live"), {})
    assert adapter.validate(p)


@pytest.mark.parametrize(("live", "env"), [("live", None), ("fixture", "1")])
def test_egress_needs_both_switches(live, env, monkeypatch):
    if env:
        monkeypatch.setenv("DESK_ALLOW_MODEL_EGRESS", env)
    else:
        monkeypatch.delenv("DESK_ALLOW_MODEL_EGRESS", raising=False)
    p = make_profile("openai")
    adapter = ADAPTERS["openai"].from_settings(p, make_settings(provider=live))
    with respx.mock(assert_all_called=False) as router:
        route = router.post(ROUTES["openai"][1])
        with pytest.raises(ProviderError) as err:
            adapter.invoke(request(), uuid.uuid4())
    assert err.value.kind == "egress_disabled"
    assert not route.called


@pytest.mark.parametrize(
    ("effect", "expected", "kind"),
    [
        (httpx.ReadTimeout("slow"), ProviderTimeout, None),
        (httpx.ConnectError("down"), ProviderError, "outage"),
        (httpx.Response(503), ProviderError, "outage"),
        (httpx.Response(401), ProviderError, "auth"),
    ],
)
def test_transport_failures(effect, expected, kind, monkeypatch):
    monkeypatch.setenv("DESK_MODEL_KEY_OPENAI", "k")
    monkeypatch.setenv("DESK_ALLOW_MODEL_EGRESS", "1")
    adapter = adapter_for(make_profile("openai"), make_settings(provider="live"), {})
    with respx.mock() as router:
        route = router.post(ROUTES["openai"][1])
        if isinstance(effect, httpx.Response):
            route.mock(return_value=effect)
        else:
            route.mock(side_effect=effect)
        with pytest.raises(expected) as err:
            adapter.invoke(request(), uuid.uuid4())
    if kind:
        assert err.value.kind == kind


def test_missing_usage_is_pending_never_zero(monkeypatch):
    monkeypatch.setenv("DESK_MODEL_KEY_OPENAI", "k")
    monkeypatch.setenv("DESK_ALLOW_MODEL_EGRESS", "1")
    adapter = adapter_for(make_profile("openai"), make_settings(provider="live"), {})
    body = recording("openai")["response"]
    del body["usage"]
    with respx.mock() as router:
        router.post(ROUTES["openai"][1]).mock(return_value=httpx.Response(200, json=body))
        assert adapter.invoke(request(), uuid.uuid4()).finality == "pending"


def test_upper_bound_covers_max_output():
    adapter = adapter_for(make_profile("openai"), make_settings(provider="live"), {})
    req = request()
    req.input_tokens_bound = 1000
    tariff = Tariff("v", Decimal(2), Decimal(1), Decimal(3), Decimal(8))
    # 1000 input at the dearest input rate (3) + 500 output at 8
    assert adapter.estimate_upper_bound(req, tariff) == Decimal("0.007")


def test_fixture_setting_uses_fixture_adapter_for_every_provider():
    for provider in ROUTES:
        adapter = adapter_for(make_profile(provider), make_settings(), {})
        assert adapter.provider_type == "fixture"
        assert adapter.validate(make_profile(provider)) == []


def test_anthropic_gets_the_role_schema_without_the_limits_it_rejects():
    """Anthropic structured outputs refuse minimum/maximum/length/item limits (HTTP 400). The
    gateway's own RoleOutput validation keeps them, as the official SDKs do."""
    from research_worker.gateway.registry import response_schema

    req = request()
    req.response_schema = response_schema("challenger")
    assert '"maximum"' in json.dumps(req.response_schema)  # the role schema carries limits
    adapter = ADAPTERS["anthropic"].from_settings(make_profile("anthropic"), make_settings())
    _, body = adapter.build(req)
    sent = json.dumps(body["output_config"]["format"]["schema"])
    for word in ("minimum", "maximum", "multipleOf", "minLength", "maxLength", "maxItems"):
        assert f'"{word}"' not in sent
    assert '"enum"' in sent  # what Anthropic supports stays
