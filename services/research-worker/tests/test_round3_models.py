"""Round 3, W3-MODELS (R-F F3, F10): the bounded life of a pending usage attempt and reasoning
per model on Groq. Recordings and the fake desk only."""

import json
import uuid
from datetime import UTC, datetime, timedelta

import httpx
import pytest
import respx
from conftest import RUN_ID, TENANT, make_settings, profile

from research_worker.gateway.base import ModelRequest, ProviderError
from research_worker.gateway.providers import GroqAdapter, OpenAIAdapter, groq_accepts_effort
from research_worker.gateway.registry import Gateway
from research_worker.models import PendingUsageAttempt, Reasoning, UsageSettle
from research_worker.reconcile import GRACE_S, has_lookup, reconcile_tenant

GROQ_URL = "https://api.groq.com/openai/v1/chat/completions"
NOW = datetime(2026, 12, 1, 15, 0, tzinfo=UTC)


@pytest.fixture(autouse=True)
def live_env(monkeypatch):
    monkeypatch.setenv("DESK_ALLOW_MODEL_EGRESS", "1")
    monkeypatch.setenv("DESK_MODEL_KEY_OPENROUTER", "or-key")


def pending(desk, provider, request_id, age_s=0.0, cost_basis=None) -> str:
    attempt = str(uuid.uuid4())
    item = {
        "attempt_id": attempt,
        "run_id": RUN_ID,
        "provider_type": provider,
        "provider_request_id": request_id,
        "reserved_usd": "0.06",
        "requested_at": (NOW - timedelta(seconds=age_s)).isoformat(),
    }
    if cost_basis:
        item["cost_basis"] = cost_basis
    desk.pending.append(item)
    desk.attempts[attempt] = {"logical_invocation": f"x:{attempt}", "attempt_no": 1}
    return attempt


def live_gateway(api) -> Gateway:
    return Gateway(api, make_settings(provider="profile"), clock=NOW.timestamp)


CAP = {"finality": "final", "raw_usage": None, "cost_basis": "upper_bound"}


# --- F10 -----------------------------------------------------------------------------------


def test_a_timed_out_groq_attempt_is_settled_at_its_upper_bound(desk, api):
    """Groq has no cost lookup and a timeout has no request id: waiting cannot help."""
    timed_out = pending(desk, "groq", None)
    answered = pending(desk, "groq", "chatcmpl-1")
    reconcile_tenant(api, live_gateway(api), uuid.UUID(TENANT))
    assert desk.reconciles == []
    assert desk.settles == [
        (timed_out, CAP),
        (answered, {**CAP, "provider_request_id": "chatcmpl-1"}),
    ]
    # the worker names no amount: the desk charges what it reserved
    for _, body in desk.settles:
        assert not {"estimated_cost", "reported_cost"} & set(body)


def test_a_provider_with_a_lookup_gets_a_grace_period_first(desk, api):
    endpoint = "https://openrouter.ai/api/v1"
    desk.profiles[0] = profile(
        "coordinator",
        provider="openrouter",
        provider_id=str(uuid.uuid5(uuid.NAMESPACE_URL, "openrouter")),
        endpoint=endpoint,
        credential_method="vault",
        secret_ref="vault:or",
    )
    fresh = pending(desk, "openrouter", "gen-fresh", age_s=GRACE_S - 1)
    stale = pending(desk, "openrouter", "gen-stale", age_s=GRACE_S)
    no_id = pending(desk, "openrouter", None)
    with respx.mock(assert_all_called=False) as router:
        router.get(f"{endpoint}/generation").mock(return_value=httpx.Response(404))
        reconcile_tenant(api, live_gateway(api), uuid.UUID(TENANT))
    capped = [attempt for attempt, body in desk.settles if body.get("cost_basis") == "upper_bound"]
    assert capped == [stale, no_id]
    assert fresh not in capped and desk.reconciles == []


def test_a_capped_attempt_is_corrected_by_a_late_record_and_never_capped_again(desk, api):
    endpoint = "https://openrouter.ai/api/v1"
    desk.profiles[0] = profile(
        "coordinator",
        provider="openrouter",
        provider_id=str(uuid.uuid5(uuid.NAMESPACE_URL, "openrouter")),
        endpoint=endpoint,
        credential_method="vault",
        secret_ref="vault:or",
    )
    found = pending(desk, "openrouter", "gen-1", age_s=GRACE_S * 3, cost_basis="upper_bound")
    pending(desk, "openrouter", "gen-2", age_s=GRACE_S * 3, cost_basis="upper_bound")
    pending(desk, "groq", "chatcmpl-9", cost_basis="upper_bound")
    with respx.mock(assert_all_called=False) as router:
        router.get(f"{endpoint}/generation", params={"id": "gen-1"}).mock(
            return_value=httpx.Response(200, json={"data": {"id": "gen-1", "total_cost": 0.0012}})
        )
        router.get(f"{endpoint}/generation", params={"id": "gen-2"}).mock(
            return_value=httpx.Response(404)
        )
        reconcile_tenant(api, live_gateway(api), uuid.UUID(TENANT))
    assert desk.reconciles == [
        (found, {"finality": "final", "cost_usd": "0.0012", "provider_request_id": "gen-1"})
    ]
    assert desk.settles == []


def test_lookup_needs_a_provider_that_has_one_and_a_request_id():
    def attempt(provider, request_id):
        return PendingUsageAttempt(
            attempt_id=uuid.uuid4(),
            run_id=uuid.UUID(RUN_ID),
            provider_type=provider,
            provider_request_id=request_id,
            reserved_usd="0.06",
        )

    assert has_lookup(attempt("openrouter", "gen-1"))
    assert not has_lookup(attempt("openrouter", None))
    assert not has_lookup(attempt("groq", "chatcmpl-1"))
    assert not has_lookup(attempt("unknown", "x"))


def test_the_upper_bound_settle_omits_the_basis_everywhere_else():
    body = UsageSettle(finality="pending", raw_usage=None).model_dump(mode="json")
    assert "cost_basis" not in body


# --- F3 ------------------------------------------------------------------------------------


def request(model: str, effort: str = "low") -> ModelRequest:
    return ModelRequest(
        model=model,
        messages=[{"role": "user", "content": "hi"}],
        max_output_tokens=64,
        timeout_s=5,
        reasoning=Reasoning(kind="effort", value=effort),
    )


def chat(text: str = "{}") -> httpx.Response:
    return httpx.Response(
        200,
        json={
            "id": "c1",
            "model": "m",
            "choices": [{"message": {"content": text}}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 5},
        },
    )


def test_groq_sends_reasoning_effort_only_to_a_model_known_to_accept_it():
    adapter = GroqAdapter(None, "k", True)
    assert groq_accepts_effort("openai/gpt-oss-120b")
    assert groq_accepts_effort("groq-reasoning-demo")
    assert not groq_accepts_effort("llama-3.3-70b-versatile")
    _, body = adapter.build(request("openai/gpt-oss-120b"))
    assert body["reasoning_effort"] == "low"
    _, body = adapter.build(request("llama-3.3-70b-versatile"))
    assert "reasoning_effort" not in body
    _, body = adapter.build(request("openai/gpt-oss-120b", "default"))
    assert "reasoning_effort" not in body


def refusal(param: str) -> httpx.Response:
    return httpx.Response(
        400,
        json={
            "error": {
                "message": f"`{param}` is not supported with this model",
                "type": "invalid_request_error",
                "param": param,
            }
        },
    )


def test_a_400_naming_the_reasoning_parameter_drops_it_and_retries_once():
    adapter = GroqAdapter(None, "k", True)
    with respx.mock() as router:
        route = router.post(GROQ_URL).mock(side_effect=[refusal("reasoning_effort"), chat()])
        result = adapter.invoke(request("openai/gpt-oss-120b"), uuid.uuid4())
    assert result.provider_request_id == "c1"
    first, second = (json.loads(c.request.content) for c in route.calls)
    assert first["reasoning_effort"] == "low" and "reasoning_effort" not in second
    assert {k: v for k, v in first.items() if k != "reasoning_effort"} == second


def test_the_retry_happens_once_and_only_for_that_parameter():
    adapter = GroqAdapter(None, "k", True)
    with respx.mock() as router:
        route = router.post(GROQ_URL).mock(return_value=refusal("reasoning_effort"))
        with pytest.raises(ProviderError) as err:
            adapter.invoke(request("openai/gpt-oss-120b"), uuid.uuid4())
    assert err.value.kind == "invalid_request" and route.call_count == 2
    with respx.mock() as router:
        route = router.post(GROQ_URL).mock(return_value=refusal("response_format"))
        with pytest.raises(ProviderError):
            adapter.invoke(request("openai/gpt-oss-120b"), uuid.uuid4())
    assert route.call_count == 1
    # nothing to drop: the request carried no reasoning setting
    with respx.mock() as router:
        route = router.post(GROQ_URL).mock(return_value=refusal("reasoning_effort"))
        with pytest.raises(ProviderError):
            adapter.invoke(request("llama-3.3-70b-versatile"), uuid.uuid4())
    assert route.call_count == 1


def test_openai_drops_its_reasoning_setting_the_same_way():
    adapter = OpenAIAdapter(None, "k", True)
    reply = httpx.Response(
        200,
        json={
            "id": "r1",
            "model": "m",
            "output": [{"type": "message", "content": [{"type": "output_text", "text": "{}"}]}],
            "usage": {"input_tokens": 1, "output_tokens": 1},
        },
    )
    with respx.mock() as router:
        route = router.post("https://api.openai.com/v1/responses").mock(
            side_effect=[refusal("reasoning.effort"), reply]
        )
        adapter.invoke(request("some-model"), uuid.uuid4())
    assert "reasoning" not in json.loads(route.calls[1].request.content)


def test_an_attempt_left_in_flight_is_capped_like_a_pending_one(desk, api):
    """Round 5, D: the desk lists an attempt still in flight after 15 minutes (a crash between
    start and settle, a swallowed settle failure) with the pending ones. It has no request id,
    so no lookup can help, whatever the provider: it is capped at the reserved upper bound and
    never reconciled as unbilled."""
    crashed = pending(desk, "groq", None, age_s=GRACE_S + 60)
    with_lookup = pending(desk, "openrouter", None, age_s=GRACE_S + 60)
    reconcile_tenant(api, live_gateway(api), uuid.UUID(TENANT))
    assert desk.reconciles == []
    assert desk.settles == [(crashed, CAP), (with_lookup, CAP)]
