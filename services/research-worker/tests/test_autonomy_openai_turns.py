"""OpenAITurns: the OpenAI-compatible chat-completions model, offline (injected transports)."""

import json
from decimal import Decimal
from typing import Any

import httpx
import pytest
from test_autonomy import TARIFF, FakeDesk, tc  # noqa: F401
from test_autonomy import run as run_team_script  # noqa: F401

from research_worker.autonomy.openai_turns import OpenAITurns, from_openai, to_openai
from research_worker.autonomy.team import Limits, compiled_team, start
from research_worker.autonomy.tools import TOOLS
from research_worker.autonomy.turns import EgressDisabled, SpendRefused
from research_worker.gateway.base import ProviderError, ProviderTimeout, Tariff

URL = "https://api.groq.test/openai/v1"


def completion(message: dict[str, Any], usage: dict[str, Any] | None = None) -> dict[str, Any]:
    return {
        "id": "chatcmpl-1",
        "model": "m-resolved",
        "choices": [{"index": 0, "message": {"role": "assistant", **message}}],
        **({"usage": usage} if usage is not None else {}),
    }


def model(handler, **over: Any) -> OpenAITurns:
    args: dict[str, Any] = {
        "tariff": TARIFF,
        "per_call_cap": Decimal("0.08"),
        "endpoint": URL,
        "client": httpx.Client(transport=httpx.MockTransport(handler)),
        "provider_type": "groq",
    }
    return OpenAITurns("m", "secret", **{**args, **over})


def calling(name: str, arguments: str, id_: str | None = "call_1") -> dict[str, Any]:
    call: dict[str, Any] = {"type": "function", "function": {"name": name, "arguments": arguments}}
    if id_ is not None:
        call["id"] = id_
    return {"content": None, "tool_calls": [call]}


SPEC = [TOOLS["screen_and_score"].spec()]


def ask(m: OpenAITurns, messages: list[dict] | None = None):
    return m.next_turn("coordinator", messages or [{"role": "user", "content": "go"}], SPEC, 0)


def test_needs_explicit_egress(monkeypatch):
    monkeypatch.delenv("DESK_ALLOW_MODEL_EGRESS", raising=False)
    with pytest.raises(EgressDisabled):
        OpenAITurns("m", "k", tariff=TARIFF, per_call_cap=Decimal("0.08"), endpoint=URL)
    monkeypatch.setenv("DESK_ALLOW_MODEL_EGRESS", "1")
    with pytest.raises(EgressDisabled):  # provider is still the fixture default
        OpenAITurns("m", "k", tariff=TARIFF, per_call_cap=Decimal("0.08"), endpoint=URL)
    with pytest.raises(EgressDisabled):
        OpenAITurns(
            "m", "k", tariff=TARIFF, per_call_cap=Decimal("0.08"), endpoint=URL,
            provider="live", allow_egress=False,
        )  # fmt: skip
    OpenAITurns(
        "m", "k", tariff=TARIFF, per_call_cap=Decimal("0.08"), endpoint=URL, provider="live"
    ).client.close()


def test_a_cap_and_a_tariff_are_required():
    with pytest.raises(ValueError):
        model(lambda r: None, per_call_cap=Decimal(0))
    with pytest.raises(ValueError):
        model(lambda r: None, tariff=None)


def test_conversion_to_the_openai_shape():
    messages = [
        {"role": "system", "content": "policy"},
        {"role": "user", "content": "task"},
        {
            "role": "assistant",
            "content": "",
            "tool_calls": [{"id": "a", "name": "note", "args": {"z": 1, "a": "x"}}],
        },
        {"role": "tool", "tool_call_id": "a", "name": "note", "content": "{}"},
        {"role": "assistant", "content": "", "tool_calls": []},
        {"role": "assistant", "content": "done"},
    ]
    out = to_openai(messages)
    assert out[0] == {"role": "system", "content": "policy"}
    assert out[2]["content"] is None
    assert out[2]["tool_calls"] == [
        {
            "id": "a",
            "type": "function",
            "function": {"name": "note", "arguments": '{"a": "x", "z": 1}'},
        }
    ]
    assert out[3] == {"role": "tool", "tool_call_id": "a", "content": "{}"}
    assert out[4]["content"] == "(no reply)" and "tool_calls" not in out[4]
    assert out[5]["content"] == "done"


def test_request_shape_and_tool_call_parsing():
    seen: list[httpx.Request] = []

    def handler(request: httpx.Request) -> httpx.Response:
        seen.append(request)
        return httpx.Response(200, json=completion(calling("screen_and_score", "{}")))

    turn = ask(model(handler))
    request = seen[0]
    assert str(request.url) == f"{URL}/chat/completions"
    assert request.headers["authorization"] == "Bearer secret"
    body = json.loads(request.content)
    assert body["tool_choice"] == "auto" and body["max_completion_tokens"] == 2048
    fn = body["tools"][0]["function"]
    assert body["tools"][0]["type"] == "function"
    assert fn["name"] == "screen_and_score" and fn["parameters"]["type"] == "object"
    assert [(c.id, c.name, c.args) for c in turn.tool_calls] == [("call_1", "screen_and_score", {})]
    assert turn.request_id == "chatcmpl-1" and turn.resolved_model == "m-resolved"


def test_token_limit_key_and_headers_follow_the_provider():
    def handler(request):
        return httpx.Response(200, json=completion({"content": "hi"}))

    bodies = []

    def spy(request):
        bodies.append((json.loads(request.content), request.headers.get("authorization")))
        return handler(request)

    ask(model(spy, provider_type="ollama", endpoint="http://localhost:11434/v1"))
    ask(model(spy, provider_type="openrouter", endpoint="https://openrouter.ai/api/v1"))
    ollama, router = bodies
    assert "max_tokens" in ollama[0] and "max_completion_tokens" not in ollama[0]
    assert router[0]["provider"] == {"allow_fallbacks": False} and router[0]["usage"]
    # a keyless local server gets no Authorization header
    keyless = OpenAITurns(
        "m", "", tariff=TARIFF, per_call_cap=Decimal("0.08"), endpoint="http://localhost:1/v1",
        client=httpx.Client(transport=httpx.MockTransport(spy)), provider_type="custom",
    )  # fmt: skip
    ask(keyless)
    assert bodies[-1][1] is None


def test_a_text_only_reply_has_no_tool_calls():
    turn = ask(model(lambda r: httpx.Response(200, json=completion({"content": "thinking"}))))
    assert turn.text == "thinking" and turn.tool_calls == [] and turn.usage is None
    assert turn.cost > 0  # no usage reported: unknown billing counts at the worst case, not zero


@pytest.mark.parametrize("arguments", ["{not json", '["a list"]', "null", '"str"'])
def test_malformed_arguments_become_text_never_a_guessed_call(arguments):
    turn = ask(model(lambda r: httpx.Response(200, json=completion(calling("note", arguments)))))
    assert turn.tool_calls == []
    assert "malformed arguments" in turn.text and "note" in turn.text


def test_good_calls_survive_next_to_a_malformed_one_and_empty_args_mean_none():
    message = {
        "content": "",
        "tool_calls": [
            {"id": "x", "type": "function", "function": {"name": "a", "arguments": ""}},
            {"id": "y", "type": "function", "function": {"name": "b", "arguments": "{oops"}},
            {"type": "function", "function": {"name": "c", "arguments": '{"k": 1}'}},
        ],
    }
    turn = from_openai(completion(message), TARIFF, prefix="coordinator-0")
    assert [(c.id, c.name, c.args) for c in turn.tool_calls] == [
        ("x", "a", {}),
        ("coordinator-0-2", "c", {"k": 1}),
    ]
    assert "malformed arguments for b" in turn.text


def test_cost_comes_from_usage_and_the_tariff_as_decimal():
    usage = {
        "prompt_tokens": 1000,
        "completion_tokens": 200,
        "prompt_tokens_details": {"cached_tokens": 400},
        "completion_tokens_details": {"reasoning_tokens": 50},
    }
    turn = ask(model(lambda r: httpx.Response(200, json=completion({"content": "x"}, usage))))
    # 600 uncached at 3, 400 cached at 0.3, 200 output (reasoning is a subset) at 15
    assert turn.cost == (Decimal(600) * 3 + Decimal(400) * Decimal("0.3") + 200 * 15) / 1_000_000
    assert isinstance(turn.cost, Decimal)
    # MeteredTurns reads these keys to normalise the usage it settles
    assert turn.usage["input_tokens"] == 600
    assert turn.usage["cache_read_input_tokens"] == 400 and turn.usage["output_tokens"] == 200


def test_money_in_the_response_is_never_a_float():
    raw = json.dumps(completion({"content": "x"}, {"prompt_tokens": 1, "completion_tokens": 1}))
    raw = raw.replace('"usage"', '"cost": 0.1, "usage"')
    turn = ask(model(lambda r: httpx.Response(200, content=raw)))
    assert isinstance(turn.cost, Decimal)


def test_a_call_that_cannot_fit_its_cap_is_refused_before_it_is_sent():
    sent = []

    def handler(request):
        sent.append(request)
        return httpx.Response(200, json=completion({"content": "x"}))

    pricey = Tariff("v", Decimal(1000), Decimal(1000), Decimal(1000), Decimal(1000))
    with pytest.raises(SpendRefused):
        ask(model(handler, tariff=pricey))
    m = model(handler)
    m.prepare(frame_id="f", remaining_budget=Decimal("0.0000001"))
    with pytest.raises(SpendRefused):
        ask(m)
    assert sent == []
    m.prepare(frame_id="f", remaining_budget=Decimal(1))
    ask(m)  # the per-call cap still applies, and this call fits it
    assert len(sent) == 1


@pytest.mark.parametrize("status", [400, 401, 403, 429])
def test_client_errors_are_provider_errors(status):
    with pytest.raises(ProviderError) as e:
        ask(model(lambda r: httpx.Response(status, json={"error": "no"})))
    assert e.value.kind == f"http_{status}"


def test_server_errors_and_garbage_are_timeouts():
    with pytest.raises(ProviderTimeout):
        ask(model(lambda r: httpx.Response(500)))
    with pytest.raises(ProviderTimeout):
        ask(model(lambda r: httpx.Response(200, content=b"<html>")))
    with pytest.raises(ProviderTimeout):
        ask(model(lambda r: httpx.Response(200, json={"choices": []})))


def test_transport_failures_map_like_the_anthropic_adapter():
    def timeout(request):
        raise httpx.ReadTimeout("slow", request=request)

    def refused(request):
        raise httpx.ConnectError("down", request=request)

    with pytest.raises(ProviderTimeout):
        ask(model(timeout))
    with pytest.raises(ProviderError) as e:
        ask(model(refused))
    assert e.value.kind == "unreachable"


def test_an_http_driven_model_drives_the_real_team_to_a_terminal_state():
    from langgraph.checkpoint.memory import InMemorySaver

    replies = iter(
        [
            calling("screen_and_score", "{}", "c1"),
            calling("abstain", json.dumps({"reason_code": "NO_TRADE", "message": "stop"}), "c2"),
        ]
    )
    requests: list[dict] = []

    def handler(request: httpx.Request) -> httpx.Response:
        requests.append(json.loads(request.content))
        return httpx.Response(200, json=completion(next(replies)))

    desk = FakeDesk()
    graph = compiled_team(model(handler), desk, InMemorySaver(), clock=lambda: 0.0)
    out = graph.invoke(
        start("Find a trade in the KITE session.", Limits(), now=0.0),
        {"configurable": {"thread_id": "t-http"}},
    )
    assert desk.submitted == []
    assert len(requests) == 2
    # the second request carries the first call's id and its tool result back to the model
    roles = [m["role"] for m in requests[1]["messages"]]
    assert roles[-2:] == ["assistant", "tool"]
    assert requests[1]["messages"][-1]["tool_call_id"] == "c1"
    assert "NO_TRADE" in json.dumps(out, default=str)


@pytest.mark.parametrize(
    ("status", "billed"), [(400, None), (401, False), (404, False), (429, False)]
)
def test_a_400_may_have_been_billed_and_other_refusals_were_not(
    status: int, billed: bool | None
) -> None:
    """Groq answers 400 `tool_use_failed` after generating: unknown billing is never booked as zero."""
    m = model(lambda request: httpx.Response(status, json={"error": {"code": "tool_use_failed"}}))
    with pytest.raises(ProviderError) as e:
        ask(m)
    assert e.value.billed is billed


def test_metered_settles_an_unknown_billing_refusal_pending() -> None:
    from test_autonomy_team import MSGS, FakeApi, metered

    api = FakeApi()
    inner = model(lambda request: httpx.Response(400, json={"error": {"code": "tool_use_failed"}}))
    with pytest.raises(ProviderError):
        metered(inner, api).next_turn("coordinator", MSGS, [], 0)
    assert api.calls[-1][1].finality == "pending"


def bad_reply(request: httpx.Request) -> httpx.Response:
    err = {
        "code": "tool_use_failed",
        "message": "Failed to call a function",
        "failed_generation": "<|call|>oops",
    }
    return httpx.Response(400, json={"error": err})


def test_a_reply_the_provider_rejected_carries_what_the_model_wrote() -> None:
    with pytest.raises(ProviderError) as e:
        ask(model(bad_reply))
    assert e.value.kind == "reply_invalid" and e.value.billed is None
    assert "tool_use_failed" in str(e.value) and "<|call|>oops" in str(e.value)


def run_http_team(handler) -> tuple[dict, list[dict]]:
    from langgraph.checkpoint.memory import InMemorySaver

    requests: list[dict] = []

    def record(request: httpx.Request) -> httpx.Response:
        requests.append(json.loads(request.content))
        return handler(request)

    graph = compiled_team(model(record), FakeDesk(), InMemorySaver(), clock=lambda: 0.0)
    out = graph.invoke(
        start("Find a trade in the KITE session.", Limits(), now=0.0),
        {"configurable": {"thread_id": "t-repair"}},
    )
    return out, requests


def test_the_agent_sees_a_rejected_reply_and_tries_again_once() -> None:
    abstain = calling("abstain", json.dumps({"reason_code": "NO_TRADE", "message": "stop"}), "c1")
    replies = iter([bad_reply, lambda r: httpx.Response(200, json=completion(abstain))])
    out, requests = run_http_team(lambda r: next(replies)(r))
    assert len(requests) == 2
    assert "<|call|>oops" in requests[1]["messages"][-1]["content"]
    assert out.get("terminal") != "PROVIDER_OUTAGE" and "NO_TRADE" in json.dumps(out, default=str)


def test_a_second_rejected_reply_in_a_row_ends_the_run() -> None:
    out, requests = run_http_team(bad_reply)
    assert len(requests) == 2 and out["terminal"] == "PROVIDER_OUTAGE"


def test_a_challenger_rejected_twice_is_an_objection_and_the_run_goes_on() -> None:
    delegate = calling("delegate", json.dumps({"role": "challenger", "task": "attack it"}), "d1")
    abstain = calling("abstain", json.dumps({"reason_code": "NO_TRADE", "message": "stop"}), "c1")
    ok = lambda body: lambda r: httpx.Response(200, json=completion(body))
    replies = iter([ok(delegate), bad_reply, bad_reply, ok(abstain)])
    out, requests = run_http_team(lambda r: next(replies)(r))
    assert len(requests) == 4
    assert out["terminal"] != "PROVIDER_OUTAGE" and out["challenged"] is True
    assert "did not reach a verdict" in out["objection"]
    assert "rejected" in requests[3]["messages"][-1]["content"]  # the desk head is told why


def test_length_limits_stay_with_our_validator_and_are_not_sent_to_the_provider() -> None:
    from research_worker.autonomy.tools import specs_for

    body = model(bad_reply).payload([{"role": "user", "content": "go"}], specs_for("challenger"))
    assert "maxLength" not in json.dumps(body)


def test_an_empty_specialist_reply_is_sent_back_not_passed_up() -> None:
    delegate = calling("delegate", json.dumps({"role": "challenger", "task": "attack it"}), "d1")
    abstain = calling("abstain", json.dumps({"reason_code": "NO_TRADE", "message": "stop"}), "c1")
    ok = lambda body: lambda r: httpx.Response(200, json=completion(body))
    replies = iter([ok(delegate), ok({"content": ""}), ok({"content": "too risky"}), ok(abstain)])
    _, requests = run_http_team(lambda r: next(replies)(r))
    assert len(requests) == 4
    assert "finish" in requests[2]["messages"][-1]["content"]  # the challenger was nudged
    assert "too risky" in requests[3]["messages"][-1]["content"]  # its real report went up


def test_a_rate_limit_waits_as_the_provider_asks_then_retries_once(monkeypatch) -> None:
    import research_worker.autonomy.team as team_module

    waits: list[float] = []
    monkeypatch.setattr(team_module.time, "sleep", waits.append)
    limited = lambda r: httpx.Response(
        429,
        headers={"x-ratelimit-reset-tokens": "7.5s"},
        json={"error": {"code": "rate_limit_exceeded", "message": "TPM"}},
    )
    abstain = calling("abstain", json.dumps({"reason_code": "NO_TRADE", "message": "stop"}), "c1")
    replies = iter([limited, lambda r: httpx.Response(200, json=completion(abstain))])
    out, requests = run_http_team(lambda r: next(replies)(r))
    assert waits == [7.5] and len(requests) == 2
    assert out.get("terminal") != "PROVIDER_OUTAGE"
    # a second limit in a row, or a wait too long to sit out, still ends the run
    out, _ = run_http_team(limited)
    assert out["terminal"] == "PROVIDER_OUTAGE" and "rate_limit_exceeded" in out["terminal_message"]
