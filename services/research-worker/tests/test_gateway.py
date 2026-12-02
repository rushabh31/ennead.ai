"""Gateway lifecycle for real (mocked) routes: caps, pricing, fallback, repair, dedupe."""

import json
import uuid
from decimal import Decimal

import httpx
import pytest
import respx
from conftest import RUN_ID, SESSION, make_settings, profile

from research_worker.gateway.base import Abstain, ModelRequest, Tariff
from research_worker.gateway.registry import Gateway, parse_faults
from research_worker.models import RunContext

FALLBACK_ID = str(uuid.uuid4())
PRIMARY = "https://api.openai.com/v1/responses"
FALLBACK = "https://api.groq.com/openai/v1/chat/completions"
OUTPUT = SESSION["fixture_provider_outputs"]["news_analyst"]


@pytest.fixture(autouse=True)
def live_env(monkeypatch):
    monkeypatch.setenv("DESK_ALLOW_MODEL_EGRESS", "1")
    monkeypatch.setenv("DESK_MODEL_KEY_OPENAI", "k1")
    monkeypatch.setenv("DESK_MODEL_KEY_GROQ", "k2")


def context(desk) -> RunContext:
    desk.profiles[1] = profile(
        "news_analyst",
        credential_method="vault",
        secret_ref="vault:openai",
        fallback_routes=[{"provider_id": FALLBACK_ID, "model_ref": "fallback-model"}],
    )
    desk.profiles[2] = profile(
        "technical_analyst",
        provider="groq",
        provider_id=FALLBACK_ID,
        credential_method="vault",
        secret_ref="vault:groq",
        endpoint="https://api.groq.com/openai/v1",
        reasoning={"kind": "none", "value": "default"},
    )
    return RunContext.model_validate(desk.context())


def openai_response(text: str, usage: bool = True) -> httpx.Response:
    body = {
        "id": "resp_1",
        "model": "rec-openai-model",
        "output": [{"type": "message", "content": [{"type": "output_text", "text": text}]}],
    }
    if usage:
        body["usage"] = {"input_tokens": 1000, "output_tokens": 100}
    return httpx.Response(200, json=body)


def chat_response(text: str) -> httpx.Response:
    return httpx.Response(
        200,
        json={
            "id": "c1",
            "model": "fallback-model",
            "choices": [{"message": {"content": text}}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 5},
        },
    )


def request() -> ModelRequest:
    return ModelRequest(
        model="", messages=[{"role": "user", "content": "go"}], context_digest="sha256:x"
    )


def invoke(gateway, ctx):
    return gateway.invoke_role(ctx, "news_analyst", "collect", request())


TARIFFS = {
    ("openai", "rec-openai-model"): Tariff("t1", Decimal(2), Decimal("0.5"), Decimal(0), Decimal(8))
}


def gateway(api, **kwargs) -> Gateway:
    return Gateway(api, make_settings(provider="live"), **kwargs)


def test_real_route_estimates_cost_and_dedupes(desk, api):
    ctx = context(desk)
    gw = gateway(api, tariffs=TARIFFS)
    with respx.mock() as router:
        route = router.post(PRIMARY).mock(return_value=openai_response(json.dumps(OUTPUT)))
        first = invoke(gw, ctx)
        second = invoke(gw, ctx)
    assert route.call_count == 1 and first == second
    assert first.logical_invocation == "news_analyst:collect:1"
    assert str(first.run_id) == RUN_ID
    ((_, settle),) = desk.settles
    assert settle["finality"] == "final"
    assert settle["estimated_cost"] == "0.0028"
    assert settle["price_table_version"] == "t1"
    (reservation,) = desk.reservations.values()
    assert Decimal(reservation["max_cost"]) <= Decimal("0.08")
    assert next(iter(desk.attempts.values()))["is_fixture"] is False


def test_unknown_price_reserves_cap_and_stays_pending(desk, api):
    ctx = context(desk)
    with respx.mock() as router:
        router.post(PRIMARY).mock(return_value=openai_response(json.dumps(OUTPUT)))
        invoke(gateway(api), ctx)
    assert next(iter(desk.reservations.values()))["max_cost"] == "0.08"
    ((_, settle),) = desk.settles
    assert settle["finality"] == "pending"
    assert "estimated_cost" not in settle


def test_outage_uses_listed_fallback_on_same_budget(desk, api):
    ctx = context(desk)
    with respx.mock() as router:
        router.post(PRIMARY).mock(return_value=httpx.Response(503))
        router.post(FALLBACK).mock(return_value=chat_response(json.dumps(OUTPUT)))
        invoke(gateway(api, sleep=lambda _: None), ctx)
    attempts = list(desk.attempts.values())
    # a 5xx is retried within max_attempts (2) before the fallback is used
    assert [a["route"] for a in attempts] == ["primary", "primary", f"fallback:{FALLBACK_ID}"]
    assert [a["attempt_no"] for a in attempts] == [1, 2, 3]
    assert len({a["reservation_id"] for a in attempts}) == 1
    # a 5xx may come after the provider generated and charged: unknown billing is never booked
    # as zero, so both failed attempts stay `pending` for the reconciler (lookup or cap)
    assert [s["finality"] for _, s in desk.settles] == [
        "pending",
        "pending",
        "pending",
    ]


def test_without_egress_a_live_profile_is_an_outage(desk, api, monkeypatch):
    monkeypatch.delenv("DESK_ALLOW_MODEL_EGRESS")
    ctx = context(desk)
    with pytest.raises(Abstain) as err:
        invoke(gateway(api), ctx)
    assert err.value.reason_code == "PROVIDER_OUTAGE"


def test_unpinned_evidence_is_repaired_once_then_fails(desk, api):
    ctx = context(desk)
    bad = json.loads(json.dumps(OUTPUT))
    bad["output"]["evidence_ids"] = ["E-999@1"]
    with respx.mock() as router:
        route = router.post(PRIMARY).mock(return_value=openai_response(json.dumps(bad)))
        with pytest.raises(Abstain) as err:
            invoke(gateway(api), ctx)
    assert err.value.reason_code == "SCHEMA_FAILURE"
    assert route.call_count == 2
    assert "E-999@1" in route.calls[1].request.content.decode()


def test_replay_under_a_new_lease_takes_a_new_attempt_number(desk, api):
    ctx = RunContext.model_validate(desk.context())
    for epoch in (1, 1, 2):
        req = request()
        req.lease_epoch = epoch
        Gateway(api, make_settings()).invoke_role(ctx, "news_analyst", "collect", req)
    assert [a["attempt_no"] for a in desk.attempts.values()] == [1, 101]
    assert len(desk.reservations) == 1


def test_fault_spec_parsing():
    assert parse_faults("challenger=schema_error_once, quant=timeout") == {
        "challenger": "schema_error_once",
        "quant": "timeout",
    }
    with pytest.raises(ValueError):
        parse_faults("quant=explode")
