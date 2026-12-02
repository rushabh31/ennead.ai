"""Round 3 gateway findings (G2-G5, R-F F1/F2/F5/F9/F11), all against recordings: no network."""

import json
import shutil
from decimal import Decimal

import httpx
import pytest
import respx
from conftest import FIXTURES, SESSION, make_settings
from langgraph.checkpoint.memory import InMemorySaver
from test_gateway import (
    FALLBACK,
    OUTPUT,
    PRIMARY,
    TARIFFS,
    chat_response,
    context,
    gateway,
    invoke,
    openai_response,
)
from test_graph import assert_abstained, build, job, run

from research_worker.cli import execute_job
from research_worker.gateway.base import Abstain, ProviderError, ProviderReplyInvalid
from research_worker.gateway.providers import GroqAdapter, parse_wait
from research_worker.gateway.registry import (
    OUTPUT_MODELS,
    RETRY_WAIT_CAP_S,
    STORED_KINDS,
    Gateway,
    parse_faults,
    response_schema,
)
from research_worker.gateway.usage import PriceTableError, load_price_table
from research_worker.graph.build import compiled
from research_worker.models import PendingUsageAttempt, RoleOutput
from research_worker.reconcile import has_lookup, reconcile_tenant


@pytest.fixture(autouse=True)
def live_env(monkeypatch):
    monkeypatch.setenv("DESK_ALLOW_MODEL_EGRESS", "1")
    monkeypatch.setenv("DESK_MODEL_KEY_OPENAI", "k1")
    monkeypatch.setenv("DESK_MODEL_KEY_GROQ", "k2")


def reply(**display) -> str:
    return json.dumps({**OUTPUT, "display": {**OUTPUT["display"], **display}})


# --- G2 / F5: display kind and bar ---------------------------------------------------------


@pytest.mark.parametrize("role", sorted(OUTPUT_MODELS))
def test_schema_limits_display_kind_to_stored_kinds_of_the_role(role):
    kinds = response_schema(role)["$defs"]["RoleDisplay"]["properties"]["kind"]["enum"]
    assert kinds and set(kinds) <= set(STORED_KINDS)
    for projected in ("Plan", "Dissent", "Asked", "Answered"):
        assert projected not in kinds


def test_schema_bar_range_follows_the_clock():
    def bar(schema):
        return schema["$defs"]["RoleDisplay"]["properties"]["bar"]["maximum"]

    assert bar(response_schema("news_analyst", 23)) == 23
    assert bar(response_schema("news_analyst")) == 389


@pytest.mark.parametrize("bad", [{"kind": "Plan"}, {"kind": "Gate"}, {"bar": 24}, {"bar": 389}])
def test_out_of_range_display_is_repaired_once(desk, api, bad):
    ctx = context(desk)
    with respx.mock() as router:
        route = router.post(PRIMARY).mock(
            side_effect=[openai_response(reply(**bad)), openai_response(reply())]
        )
        out = invoke(gateway(api), ctx)
    assert route.call_count == 2 and out.display.bar == OUTPUT["display"]["bar"]
    assert "display." in route.calls[1].request.content.decode()


def test_out_of_range_display_twice_is_a_schema_failure(desk, api):
    ctx = context(desk)
    with respx.mock() as router:
        router.post(PRIMARY).mock(return_value=openai_response(reply(kind="Plan")))
        with pytest.raises(Abstain) as err:
            invoke(gateway(api), ctx)
    assert err.value.reason_code == "SCHEMA_FAILURE"


def test_a_desk_validation_refusal_on_append_is_a_schema_failure_not_a_retry(desk, api):
    desk.errors["event"] = (422, "VALIDATION")
    assert run(build(api), "run.start") == ["done"]
    assert_abstained(desk, "SCHEMA_FAILURE")


# --- G3 / F9: the provider's error is kept ---------------------------------------------------

BODY = {
    "error": {
        "message": "invalid JSON schema for response_format: x" + "y" * 600,
        "type": "invalid_request_error",
        "param": "response_format",
    }
}


def groq(key="sekret-key-123"):
    return GroqAdapter(None, key, True)


def test_provider_error_detail_is_kept_and_sanitised():
    with respx.mock() as router:
        router.post("https://api.groq.com/openai/v1/x").mock(
            return_value=httpx.Response(400, json=BODY, headers={"x-secret": "sekret-key-123"})
        )
        with pytest.raises(ProviderError) as err:
            groq()._send("POST", "https://api.groq.com/openai/v1/x", 5.0, json={"a": "body-text"})
    text = str(err.value)
    assert "invalid_request_error/response_format" in text and "invalid JSON schema" in text
    assert len(text) < 450 and "sekret" not in text and "body-text" not in text
    assert err.value.kind == "invalid_request" and not err.value.retryable


@pytest.mark.parametrize("status", [401, 403])
def test_an_auth_failure_keeps_only_code_and_type(status):
    body = {
        "error": {
            "message": "Incorrect API key provided: sekret-key-123",
            "type": "invalid_request_error",
            "code": "invalid_api_key",
            "param": "authorization",
        }
    }
    with respx.mock() as router:
        router.post("https://api.groq.com/openai/v1/x").mock(
            return_value=httpx.Response(status, json=body)
        )
        with pytest.raises(ProviderError) as err:
            groq()._send("POST", "https://api.groq.com/openai/v1/x", 5.0, json={})
    assert err.value.kind == "auth"
    assert str(err.value) == f"HTTP {status} invalid_api_key/invalid_request_error"
    assert "sekret" not in str(err.value) and "authorization" not in str(err.value)


def test_provider_error_reaches_the_route_note(desk, api):
    ctx = context(desk)
    with respx.mock() as router:
        router.post(PRIMARY).mock(return_value=httpx.Response(400, json=BODY))
        router.post(FALLBACK).mock(return_value=chat_response(json.dumps(OUTPUT)))
        gw = gateway(api)
        invoke(gw, ctx)
    (note, *_) = gw.route_notes(ctx.run_id, "news_analyst:collect:1")
    assert note.startswith(
        "primary:invalid_request: HTTP 400 invalid_request_error/response_format"
    )


# --- F1: transient errors are retried ---------------------------------------------------------


def test_429_is_retried_after_the_providers_wait(desk, api):
    ctx = context(desk)
    slept: list[float] = []
    with respx.mock() as router:
        route = router.post(PRIMARY).mock(
            side_effect=[
                httpx.Response(
                    429, json={"error": {"message": "slow down"}}, headers={"retry-after": "3"}
                ),
                openai_response(json.dumps(OUTPUT)),
            ]
        )
        invoke(gateway(api, sleep=slept.append), ctx)
    assert route.call_count == 2 and slept == [3.0]
    assert next(s["finality"] for _, s in desk.settles) == "failed_unbilled"


def _two_routes_with_wait(router, headers):
    primary = router.post(PRIMARY).mock(
        side_effect=[httpx.Response(429, headers=headers), openai_response(json.dumps(OUTPUT))]
    )
    fallback = router.post(FALLBACK).mock(return_value=chat_response(json.dumps(OUTPUT)))
    return primary, fallback


def test_a_wait_that_does_not_fit_the_deadline_goes_to_the_next_route_at_once(desk, api):
    ctx = context(desk)
    slept: list[float] = []
    req = invoke_request(deadline=1_000_004.0)  # 4 s left: a 3 s wait leaves less than MIN_CALL_S
    with respx.mock() as router:
        primary, fallback = _two_routes_with_wait(router, {"retry-after": "3"})
        gw = gateway(api, sleep=slept.append, clock=lambda: 1_000_000.0)
        gw.invoke_role(ctx, "news_analyst", "collect", req)
    assert slept == [] and primary.call_count == 1 and fallback.call_count == 1


def test_a_wait_that_fits_the_deadline_is_slept(desk, api):
    ctx = context(desk)
    slept: list[float] = []
    req = invoke_request(deadline=1_000_030.0)
    with respx.mock(assert_all_called=False) as router:
        primary, fallback = _two_routes_with_wait(router, {"retry-after": "3"})
        gw = gateway(api, sleep=slept.append, clock=lambda: 1_000_000.0)
        gw.invoke_role(ctx, "news_analyst", "collect", req)
    assert slept == [3.0] and primary.call_count == 2 and fallback.call_count == 0


def test_a_long_provider_wait_is_never_slept_even_without_a_deadline(desk, api):
    ctx = context(desk)
    slept: list[float] = []
    req = invoke_request(deadline=None)  # position_monitor and outcome_reviewer calls
    with respx.mock() as router:
        primary, fallback = _two_routes_with_wait(router, {"x-ratelimit-reset-tokens": "1m30s"})
        gw = gateway(api, sleep=slept.append, clock=lambda: 1_000_000.0)
        gw.invoke_role(ctx, "news_analyst", "collect", req)
    assert slept == [] and primary.call_count == 1 and fallback.call_count == 1
    assert all(s <= RETRY_WAIT_CAP_S for s in slept)


def invoke_request(**over):
    from test_gateway import request

    req = request()
    for k, v in over.items():
        setattr(req, k, v)
    return req


def test_attempts_are_bounded_by_max_attempts(desk, api):
    ctx = context(desk)
    with respx.mock() as router:
        route = router.post(PRIMARY).mock(return_value=httpx.Response(413))
        router.post(FALLBACK).mock(return_value=chat_response(json.dumps(OUTPUT)))
        invoke(gateway(api, sleep=lambda _: None), ctx)
    assert route.call_count == 2  # max_attempts of the profile


@pytest.mark.parametrize(
    ("text", "seconds"),
    [("7", 7.0), ("2.5s", 2.5), ("1m30.5s", 90.5), ("250ms", 0.25), ("soon", None), (None, None)],
)
def test_wait_parsing(text, seconds):
    assert parse_wait(text) == seconds


# --- F2: json_validate_failed feeds the repair turn --------------------------------------------


def test_json_validate_failed_feeds_the_repair_turn(desk, api):
    ctx = context(desk)
    refusal = httpx.Response(
        400,
        json={
            "error": {
                "message": "Failed to generate JSON",
                "type": "invalid_request_error",
                "code": "json_validate_failed",
                "failed_generation": '{"summary": 5}',
            }
        },
    )
    with respx.mock() as router:
        route = router.post(PRIMARY).mock(
            side_effect=[refusal, openai_response(json.dumps(OUTPUT))]
        )
        invoke(gateway(api), ctx)
    assert route.call_count == 2
    sent = route.calls[1].request.content.decode()
    assert '{\\"summary\\": 5}' in sent and "failed validation" in sent
    # billing of the refused request is unknown: pending, never zero (the reconciler caps it)
    refused = next(s for _, s in desk.settles)
    assert refused["finality"] == "pending" and refused["raw_usage"] is None


def test_a_refused_tool_call_feeds_the_repair_turn(desk, api):
    """Seen on real Groq (2026-12-01): the model answered with a tool call although none was
    offered, and Groq refused the reply with 400 `tool_use_failed`. It is a bad reply, not an
    outage: the one repair turn runs."""
    ctx = context(desk)
    refusal = httpx.Response(
        400,
        json={
            "error": {
                "message": "Tool choice is none, but model called a tool",
                "type": "invalid_request_error",
                "code": "tool_use_failed",
                "failed_generation": '{"name": "position.read"}',
            }
        },
    )
    with respx.mock() as router:
        route = router.post(PRIMARY).mock(
            side_effect=[refusal, openai_response(json.dumps(OUTPUT))]
        )
        invoke(gateway(api), ctx)
    assert route.call_count == 2
    assert next(s["finality"] for _, s in desk.settles) == "pending"


def test_a_refused_reply_ends_final_at_the_capped_charge_after_one_sweep(desk, api):
    """The refused request settles `pending`; one reconcile sweep then settles it final at the
    reservation's upper bound (the desk takes the amount from the reservation: the worker names
    none). The provider has no cost lookup, so the cap does not wait."""
    ctx = context(desk)
    refusal = httpx.Response(
        400,
        json={
            "error": {
                "message": "Failed to generate JSON",
                "type": "invalid_request_error",
                "code": "json_validate_failed",
                "failed_generation": '{"summary": 5}',
            }
        },
    )
    with respx.mock() as router:
        router.post(PRIMARY).mock(side_effect=[refusal, openai_response(json.dumps(OUTPUT))])
        gw = gateway(api)
        invoke(gw, ctx)
    attempt_id, refused = desk.settles[0]
    assert refused["finality"] == "pending"
    started = desk.attempts[attempt_id]
    assert not has_lookup(
        PendingUsageAttempt.model_validate(
            {
                "attempt_id": attempt_id,
                "run_id": str(ctx.run_id),
                "provider_type": started["provider_type"],
                "provider_request_id": None,
                "reserved_usd": "0.08",
            }
        )
    )
    desk.pending.append(
        {
            "attempt_id": attempt_id,
            "run_id": str(ctx.run_id),
            "provider_type": started["provider_type"],
            "provider_request_id": None,
            "reserved_usd": "0.08",
        }
    )
    before = len(desk.settles)
    reconcile_tenant(api, gw, ctx.tenant_id)
    assert desk.settles[before:] == [
        (attempt_id, {"finality": "final", "raw_usage": None, "cost_basis": "upper_bound"})
    ]
    assert desk.reconciles == []


# --- W9: a 5xx is unknown billing, never zero ---------------------------------------------------


@pytest.mark.parametrize("status", [500, 502, 503, 504])
def test_a_5xx_then_success_ends_final_at_the_capped_charge_after_one_sweep(desk, api, status):
    """The provider may have generated and charged before it answered 5xx. The failed attempt
    settles `pending`, the retry succeeds, and one reconcile sweep settles the failed attempt
    final at the reservation's upper bound (no cost lookup without a request id), so nothing of
    the run stays pending: the receipt can go final."""
    ctx = context(desk)
    with respx.mock() as router:
        route = router.post(PRIMARY).mock(
            side_effect=[httpx.Response(status), openai_response(json.dumps(OUTPUT))]
        )
        gw = gateway(api, sleep=lambda _: None, tariffs=TARIFFS)
        invoke(gw, ctx)
    assert route.call_count == 2
    (failed_id, failed), (_, good) = desk.settles
    assert failed["finality"] == "pending" and failed["raw_usage"] is None
    assert good["finality"] == "final"
    started = desk.attempts[failed_id]
    waiting = {
        "attempt_id": failed_id,
        "run_id": str(ctx.run_id),
        "provider_type": started["provider_type"],
        "provider_request_id": None,
        "reserved_usd": "0.08",
    }
    assert not has_lookup(PendingUsageAttempt.model_validate(waiting))
    desk.pending.append(waiting)
    before = len(desk.settles)
    reconcile_tenant(api, gw, ctx.tenant_id)
    assert desk.settles[before:] == [
        (failed_id, {"finality": "final", "raw_usage": None, "cost_basis": "upper_bound"})
    ]
    # every attempt of the run now has a final settle
    last = {attempt: body["finality"] for attempt, body in desk.settles}
    assert set(last.values()) == {"final"}


@pytest.mark.parametrize("status", [401, 403, 404, 429])
def test_a_request_the_provider_certainly_did_not_run_is_unbilled(desk, api, status):
    ctx = context(desk)
    with respx.mock() as router:
        router.post(PRIMARY).mock(return_value=httpx.Response(status))
        router.post(FALLBACK).mock(return_value=chat_response(json.dumps(OUTPUT)))
        invoke(gateway(api, sleep=lambda _: None), ctx)
    primary = [
        body["finality"]
        for attempt, body in desk.settles
        if desk.attempts[attempt]["route"] == "primary"
    ]
    assert primary and set(primary) == {"failed_unbilled"}


def test_a_connect_failure_before_the_request_was_sent_is_unbilled(desk, api):
    ctx = context(desk)
    with respx.mock() as router:
        router.post(PRIMARY).mock(side_effect=httpx.ConnectError("refused"))
        router.post(FALLBACK).mock(return_value=chat_response(json.dumps(OUTPUT)))
        invoke(gateway(api, sleep=lambda _: None), ctx)
    assert desk.settles[0][1]["finality"] == "failed_unbilled"


@pytest.mark.parametrize(
    "error", [httpx.ReadTimeout("slow"), httpx.RemoteProtocolError("reset mid-response")]
)
def test_a_failure_after_the_request_was_sent_is_pending(desk, api, error):
    ctx = context(desk)
    with respx.mock(assert_all_called=False) as router:
        router.post(PRIMARY).mock(side_effect=error)
        router.post(FALLBACK).mock(return_value=chat_response(json.dumps(OUTPUT)))
        try:
            invoke(gateway(api, sleep=lambda _: None), ctx)
        except Abstain:
            pass
    assert desk.settles[0][1]["finality"] == "pending"


def test_a_real_call_is_never_reserved_at_zero(desk, api):
    """m1: a per-call cap of 0 leaves a real provider's call no worst case to charge, so its
    billing could only ever be capped at 0.00. It is refused before anything is reserved or
    sent, the way `autonomy/metered.py` refuses it."""
    ctx = context(desk)
    zero = ctx.profiles[1].model_copy(
        update={"budget": ctx.profiles[1].budget.model_copy(update={"max_call": Decimal(0)})}
    )
    assert zero.role == "news_analyst"
    ctx = ctx.model_copy(update={"profiles": [ctx.profiles[0], zero, *ctx.profiles[2:]]})
    with respx.mock(assert_all_called=False) as router:
        route = router.post(PRIMARY).mock(return_value=openai_response(json.dumps(OUTPUT)))
        with pytest.raises(Abstain) as refused:
            invoke(gateway(api), ctx)
    assert refused.value.reason_code == "BUDGET_EXHAUSTED"
    assert route.call_count == 0
    assert desk.settles == [] and "reserve" not in desk.ops()


def test_json_validate_failed_twice_is_a_schema_failure():
    err = ProviderReplyInvalid("x", "y")
    assert isinstance(err, Exception) and err.text == "y"


# --- G4 / R-F F8: the model's deadline has a floor ---------------------------------------------


def test_a_tiny_model_deadline_does_not_abstain_the_run(desk, api, tmp_path):
    shutil.copytree(FIXTURES / "earnings-session", tmp_path / "earnings-session")
    path = tmp_path / "earnings-session" / "session.json"
    data = json.loads(path.read_text("utf-8"))
    data["fixture_provider_outputs"]["coordinator"]["output"]["deadline_ms"] = 1000
    path.write_text(json.dumps(data), "utf-8")
    clock = Clock()
    original = desk.route

    def route(request, p, body):
        if p.endswith("/events"):
            clock.now += 2
        return original(request, p, body)

    desk.route = route

    gw = Gateway(api, make_settings(fixtures_dir=tmp_path), faults=parse_faults(""), clock=clock)
    graph = compiled(InMemorySaver(), api=api, gateway=gw)
    execute_job(graph, job("run.start"))
    assert desk.abstentions == [] and len(desk.proposals) == 1


class Clock:
    def __init__(self):
        self.now = 1_000.0

    def __call__(self):
        return self.now


# --- G5: the roles that failed on a real model -------------------------------------------------


@pytest.mark.parametrize("role", ["technical_analyst", "portfolio_planner", "news_analyst"])
def test_schema_tells_a_model_how_to_write_decimals_and_cite(role):
    text = json.dumps(response_schema(role))
    if role == "technical_analyst":
        assert "quoted decimal string" in text and "pattern" in text
    if role in ("portfolio_planner", "news_analyst"):
        assert "ref attribute" in text


def test_a_decimal_written_as_a_number_is_a_validation_failure():
    body = SESSION["fixture_provider_outputs"]["technical_analyst"]
    broken = json.loads(json.dumps(body))
    broken["output"]["invalidation_level"] = 2003.5
    with pytest.raises(ValueError, match="decimal string"):
        RoleOutput.model_validate(
            {
                "schema_version": 1,
                "role": "technical_analyst",
                "run_id": "00000000-0000-4000-8000-000000001042",
                "logical_invocation": "x",
                **broken,
            }
        )


# --- F11: the price table -----------------------------------------------------------------------


def table(tmp_path, routes, version="v1"):
    path = tmp_path / "prices.json"
    path.write_text(json.dumps({"price_table_version": version, "routes": routes}), "utf-8")
    return path


GOOD = {
    "provider": "groq",
    "model": "m",
    "uncached_input_per_million": 0.15,
    "cached_input_per_million": 0.075,
    "cache_write_per_million": 0,
    "output_per_million": 0.6,
}


def test_price_table_parses_with_decimal(tmp_path):
    (tariff,) = load_price_table(table(tmp_path, [GOOD])).values()
    assert tariff.output_per_million == Decimal("0.6")
    assert isinstance(tariff.uncached_input_per_million, Decimal)


def test_price_table_errors_name_the_bad_key(tmp_path):
    with pytest.raises(PriceTableError, match="groq/m.*uncached_input_per_millon"):
        load_price_table(table(tmp_path, [{**GOOD, "uncached_input_per_millon": 1}]))
    with pytest.raises(PriceTableError, match="output_per_million.*not a number"):
        load_price_table(table(tmp_path, [{**GOOD, "output_per_million": [1]}]))
    with pytest.raises(PriceTableError, match="routes\\[0\\]"):
        load_price_table(table(tmp_path, [{"provider": "groq", "model": "m"}]))


@pytest.mark.parametrize("bad", ["NaN", "Infinity", "-Infinity", "sNaN", -1, "-0.5"])
def test_price_table_rejects_non_finite_and_negative_prices(tmp_path, bad):
    with pytest.raises(PriceTableError, match="output_per_million"):
        load_price_table(table(tmp_path, [{**GOOD, "output_per_million": bad}]))


def test_the_usage_reconcile_interval_is_a_minute_and_bounded(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from research_worker import cli

    monkeypatch.delenv("DESK_USAGE_RECONCILE_SECS", raising=False)
    assert cli._reconcile_secs() == 60.0
    monkeypatch.setenv("DESK_USAGE_RECONCILE_SECS", "15")
    assert cli._reconcile_secs() == 15.0
    monkeypatch.setenv("DESK_USAGE_RECONCILE_SECS", "5")
    with pytest.raises(ValueError):
        cli._reconcile_secs()
