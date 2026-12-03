"""Slice B: AnthropicTurns error handling (F3), OpenAITurns auth redaction (F7), without() (F12)."""

from decimal import Decimal
from typing import Any

import httpx
import pytest
import respx

from research_worker.autonomy.openai_turns import OpenAITurns
from research_worker.autonomy.turns import AnthropicTurns
from research_worker.gateway.base import ProviderError, ProviderTimeout, Tariff
from research_worker.gateway.providers import ANTHROPIC_UNSUPPORTED, without
from research_worker.gateway.registry import OUTPUT_MODELS, response_schema

TARIFF = Tariff("v1", Decimal(3), Decimal("0.3"), Decimal("3.75"), Decimal(15))
URL = "https://api.anthropic.test/v1/messages"
KEY = "sk-ant-SECRET-1234567890"
MESSAGES = [{"role": "system", "content": "s"}, {"role": "user", "content": "go"}]


def anthropic() -> AnthropicTurns:
    return AnthropicTurns(
        model="claude-sonnet-5-5",
        api_key=KEY,
        endpoint="https://api.anthropic.test",
        tariff=TARIFF,
        per_call_cap=Decimal("0.08"),
        client=httpx.Client(),
    )


@respx.mock
def test_anthropic_429_is_retryable_with_the_providers_wait():
    body = {"type": "error", "error": {"type": "rate_limit_error", "message": "slow down"}}
    respx.post(URL).mock(return_value=httpx.Response(429, json=body, headers={"retry-after": "2"}))
    with pytest.raises(ProviderError) as e:
        anthropic().next_turn("desk_head", MESSAGES, [], 0)
    assert e.value.kind == "http_429"
    assert e.value.retryable and e.value.retry_after == 2.0 and e.value.billed is False
    assert "rate_limit_error" in str(e.value) and "slow down" in str(e.value)


@respx.mock
def test_anthropic_401_never_echoes_the_key():
    body = {"type": "error", "error": {"type": "authentication_error", "message": f"bad {KEY}"}}
    respx.post(URL).mock(return_value=httpx.Response(401, json=body))
    with pytest.raises(ProviderError) as e:
        anthropic().next_turn("desk_head", MESSAGES, [], 0)
    assert e.value.kind == "http_401" and e.value.billed is False
    assert KEY not in str(e.value) and "authentication_error" in str(e.value)


@respx.mock
def test_anthropic_529_overloaded_is_retryable_and_unbilled():
    body = {"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}
    respx.post(URL).mock(return_value=httpx.Response(529, json=body))
    with pytest.raises(ProviderTimeout) as e:
        anthropic().next_turn("desk_head", MESSAGES, [], 0)
    assert getattr(e.value, "retryable", False) is True and e.value.billed is False
    assert "overloaded_error" in str(e.value)


@respx.mock
def test_anthropic_500_is_retryable_but_billing_unknown():
    respx.post(URL).mock(return_value=httpx.Response(500, text="boom"))
    with pytest.raises(ProviderTimeout) as e:
        anthropic().next_turn("desk_head", MESSAGES, [], 0)
    assert getattr(e.value, "retryable", False) is True and e.value.billed is None


@respx.mock
def test_openai_401_never_echoes_the_key():
    body = {
        "error": {
            "message": f"Invalid API Key {KEY}",
            "type": "invalid_request_error",
            "code": "invalid_api_key",
        }
    }
    respx.post("https://api.groq.test/v1/chat/completions").mock(
        return_value=httpx.Response(401, json=body)
    )
    adapter = OpenAITurns(
        model="m",
        api_key=KEY,
        endpoint="https://api.groq.test/v1",
        tariff=TARIFF,
        per_call_cap=Decimal("0.08"),
        client=httpx.Client(),
    )
    with pytest.raises(ProviderError) as e:
        adapter.next_turn("desk_head", MESSAGES, [], 0)
    assert KEY not in str(e.value) and "invalid_api_key" in str(e.value)


def _objects(schema: Any):
    if isinstance(schema, dict):
        if "properties" in schema:
            yield schema
        for v in schema.values():
            yield from _objects(v)
    elif isinstance(schema, list):
        for v in schema:
            yield from _objects(v)


def test_without_keeps_properties_named_like_keywords():
    schema = {
        "type": "object",
        "properties": {
            "maximum": {"type": "integer", "maximum": 5},
            "n": {"type": "integer", "minimum": 0},
        },
        "required": ["maximum", "n"],
    }
    assert without(schema, ANTHROPIC_UNSUPPORTED) == {
        "type": "object",
        "properties": {"maximum": {"type": "integer"}, "n": {"type": "integer"}},
        "required": ["maximum", "n"],
    }


@pytest.mark.parametrize("role", sorted(OUTPUT_MODELS))
def test_stripped_role_output_keeps_every_required_property(role):
    stripped = without(response_schema(role), ANTHROPIC_UNSUPPORTED)
    for obj in _objects(stripped):
        assert set(obj.get("required", [])) <= set(obj["properties"]), obj


@respx.mock
def test_openai_5xx_is_retryable_but_billing_unknown():
    body = {"error": {"message": "over capacity", "type": "service_unavailable"}}
    respx.post("https://api.groq.test/v1/chat/completions").mock(
        return_value=httpx.Response(503, json=body)
    )
    adapter = OpenAITurns(
        model="m",
        api_key=KEY,
        endpoint="https://api.groq.test/v1",
        tariff=TARIFF,
        per_call_cap=Decimal("0.08"),
        client=httpx.Client(),
    )
    with pytest.raises(ProviderTimeout) as e:
        adapter.next_turn("desk_head", MESSAGES, [], 0)
    assert getattr(e.value, "retryable", False) is True and e.value.billed is None
    assert "over capacity" in str(e.value)
