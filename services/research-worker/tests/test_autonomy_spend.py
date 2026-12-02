"""Spend metering fails closed: unknown billing is never zero, cost is never negative, and a paid
turn is always settled (pending at worst), never repeated."""

from decimal import Decimal
from typing import Any

from langgraph.checkpoint.memory import InMemorySaver
from test_autonomy import TARIFF, FakeDesk
from test_autonomy_openai_turns import completion
from test_autonomy_team import MSGS, FakeApi, metered

from research_worker.autonomy import metered as metered_mod
from research_worker.autonomy.openai_turns import from_openai
from research_worker.autonomy.team import Limits, compiled_team, start
from research_worker.autonomy.turns import ScriptedTurns, ToolCall, Turn


class Canned:
    provider_type = "openai"

    def __init__(self, turn: Turn) -> None:
        self.turn = turn

    def next_turn(self, role, messages, tools, step):
        return self.turn


def settled(turn: Turn) -> Any:
    api = FakeApi()
    out = metered(Canned(turn), api).next_turn("coordinator", MSGS, [], 0)
    assert out is turn
    assert [c[0] for c in api.calls] == ["reserve", "start", "settle"]
    return api.calls[-1][1]


def test_a_total_only_usage_is_unknown_billing_not_zero():
    turn = from_openai(completion({"content": "hi"}, {"total_tokens": 900}), TARIFF)
    assert "input_tokens" not in (turn.usage or {})
    assert settled(turn).finality == "pending"


def test_a_missing_completion_count_is_unknown_billing_too():
    turn = from_openai(completion({"content": "hi"}, {"prompt_tokens": 100}), TARIFF)
    assert settled(turn).finality == "pending"


def test_cached_tokens_above_the_prompt_are_clamped_never_negative():
    usage = {
        "prompt_tokens": 10,
        "completion_tokens": 5,
        "prompt_tokens_details": {"cached_tokens": 50},
    }
    turn = from_openai(completion({"content": "hi"}, usage), TARIFF)
    assert turn.cost >= 0 and isinstance(turn.cost, Decimal)
    assert turn.usage is not None
    assert turn.usage["input_tokens"] == 0 and turn.usage["cache_read_input_tokens"] == 10
    assert settled(turn).finality == "final"


def test_negative_counts_are_unknown_billing():
    usage = {"prompt_tokens": -3, "completion_tokens": 5}
    turn = from_openai(completion({"content": "hi"}, usage), TARIFF)
    assert turn.cost >= 0
    assert settled(turn).finality == "pending"


def test_a_negative_cost_settles_pending():
    usage = {"input_tokens": 10, "output_tokens": 5}
    assert settled(Turn(usage=usage, cost=Decimal("-0.01"))).finality == "pending"


def test_negative_counts_in_the_shaped_usage_settle_pending():
    usage = {"input_tokens": -10, "output_tokens": 5}
    assert settled(Turn(usage=usage, cost=Decimal("0.01"))).finality == "pending"


def test_a_payload_that_fails_validation_still_settles_and_the_turn_is_kept(monkeypatch):
    def boom(**_: Any) -> Any:
        raise ValueError("invalid payload")

    monkeypatch.setattr(metered_mod, "NormalizedUsagePayload", boom)
    usage = {"input_tokens": 10, "output_tokens": 5}
    assert settled(Turn(usage=usage, cost=Decimal("0.01"))).finality == "pending"


def test_a_negative_turn_cost_never_grows_the_teams_budget():
    abstain = ToolCall(id="a", name="abstain", args={"reason_code": "NO_TRADE", "message": "x"})
    model = ScriptedTurns({"coordinator": [Turn(tool_calls=[abstain], cost=Decimal(-5))]})
    graph = compiled_team(model, FakeDesk(), InMemorySaver(), clock=lambda: 0.0)
    cfg: Any = {"configurable": {"thread_id": "t"}}
    out = graph.invoke(start("go", Limits(), now=0.0), cfg)
    assert Decimal(out["spent"]) >= 0 and Decimal(out["spent_total"]) >= 0
