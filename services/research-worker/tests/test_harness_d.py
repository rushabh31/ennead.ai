"""Slice D: the desk head never types a submitted price; endings say what really happened."""

from decimal import Decimal
from typing import Any

from test_autonomy_tools import EC, KITE, ORLN, RB, Desk, prepared, run

from research_worker.api_client import ApiError
from research_worker.autonomy.tools import exit_terms, specs_for

WORDS = {
    "thesis": "Confirmed beat.",
    "invalidation": ["The issuer retracts the release"],
    "evidence_refs": ["E-14@1"],
    "reason": "Top-ranked pair.",
}
TYPED = {  # wrong numbers a model might still type
    "entry_limit": "99.99",
    "quantity": 9999,
    "stop": "1.11",
    "targets": [{"price": "77.77", "quantity": 1}],
    "trailing_exit": "66.66",
    "time_stop_bar": 1,
}


def ready(desk: Desk, **extra: Any) -> dict[str, Any]:
    """Research done and the challenger has reviewed the sized trade."""
    return {**prepared(desk), "challenged": True, **extra}


def test_propose_plan_offers_no_price_or_size_field():
    (spec,) = [s for s in specs_for("coordinator") if s["name"] == "propose_plan"]
    assert set(spec["schema"]["properties"]) == {
        "instrument_id",
        "strategy_version",
        *WORDS,
    }


def test_wrong_model_typed_numbers_still_submit_rusts_terms():
    desk = Desk()
    args = {"instrument_id": KITE, "strategy_version": EC, **WORDS, **TYPED}
    r = run("propose_plan", "coordinator", args, ready(desk), desk)
    assert not r.error, r.content
    (plan,) = desk.submitted
    exits = exit_terms(desk.exit_policy(), 40)
    assert exits is not None
    assert plan.quantity == 40 and plan.entry_limit == Decimal("50.05")
    assert plan.stop == Decimal("49.50")
    assert [str(t.price) for t in plan.targets] == [t["price"] for t in exits["targets"]]
    assert str(plan.trailing_exit) == exits["trailing_exit"]
    assert plan.time_stop_bar == exits["time_stop_bar"]
    dumped = plan.model_dump_json()
    for typed in ("99.99", "1.11", "77.77", "66.66", "9999"):
        assert typed not in dumped


def test_an_unsized_pair_cannot_be_proposed():
    desk = Desk()
    state = ready(desk)
    state["envelope"] = {**state["envelope"], "sized": {}}
    r = run(
        "propose_plan",
        "coordinator",
        {"instrument_id": KITE, "strategy_version": EC, **WORDS},
        state,
        desk,
    )
    assert r.error and "size_preview" in r.content["message"] and not desk.submitted


def test_unattended_objection_ends_hard_objection_and_says_nobody_was_asked():
    desk = Desk()
    state = ready(desk, objection="thin liquidity")
    args = {"instrument_id": KITE, "strategy_version": EC, **WORDS}
    q = run_tool_unattended(args, state, desk, None)
    assert q.human is not None
    r = run_tool_unattended(args, state, desk, q.human.default)
    assert r.terminal is not None and r.terminal[0] == "HARD_OBJECTION"
    assert "declined" not in r.terminal[1].lower() and "nobody was asked" in r.terminal[1].lower()
    assert not desk.submitted


def test_unattended_off_top_pair_ends_hard_objection():
    desk = Desk()
    args = {"instrument_id": ORLN, "strategy_version": RB, **WORDS, "evidence_refs": ["E-31@1"]}
    r = run_tool_unattended(args, ready(desk), desk, "Decline")
    assert r.terminal is not None and r.terminal[0] == "HARD_OBJECTION"


def test_attended_decline_still_says_declined():
    desk = Desk()
    args = {"instrument_id": KITE, "strategy_version": EC, **WORDS}
    r = run(
        "propose_plan", "coordinator", args, ready(desk, objection="bad"), desk, answer="Stand down"
    )
    assert r.terminal is not None and r.terminal[0] == "DECLINED_BY_USER"


def run_tool_unattended(
    args: dict[str, Any], state: dict[str, Any], desk: Desk, answer: str | None
):
    from research_worker.autonomy.tools import Call, run_tool

    return run_tool("propose_plan", Call("coordinator", args, state, desk, answer, unattended=True))  # type: ignore[arg-type]


def test_ask_human_is_not_offered_when_unattended():
    assert "ask_human" in {s["name"] for s in specs_for("coordinator")}
    assert "ask_human" not in {s["name"] for s in specs_for("coordinator", unattended=True)}


class Abstained(Desk):
    def submit_plan(self, plan: Any, envelope: Any) -> dict[str, Any]:
        self.submitted.append(plan)
        return {
            "decision_id": "dec-1",
            "status": "rejected",
            "run_status": "Abstained",
            "gate_message": "OUTSTANDING_ORDER: an order is already working",
        }


def test_a_201_with_an_abstained_decision_does_not_end_proposed():
    desk = Abstained()
    args = {"instrument_id": KITE, "strategy_version": EC, **WORDS}
    r = run("propose_plan", "coordinator", args, ready(desk), desk)
    assert r.terminal is not None and r.terminal[0] != "PROPOSED"
    assert "OUTSTANDING_ORDER" in r.terminal[1] and r.content["status"] == "rejected"
    assert "plan" not in r.updates


def test_an_admitted_decision_reports_its_status_and_ends_proposed():
    class Admitted(Desk):
        def submit_plan(self, plan: Any, envelope: Any) -> dict[str, Any]:
            return {"decision_id": "d", "status": "auto_authorized", "run_status": "Accepted"}

    desk = Admitted()
    args = {"instrument_id": KITE, "strategy_version": EC, **WORDS}
    r = run("propose_plan", "coordinator", args, ready(desk), desk)
    assert r.terminal is not None and r.terminal[0] == "PROPOSED"
    assert r.content["status"] == "auto_authorized"


def test_an_unknown_422_is_not_labelled_stale_snapshot():
    desk = Desk()
    desk.submit_plan = lambda *a: (_ for _ in ()).throw(ApiError(422, "PAUSED", "account paused"))  # type: ignore[method-assign]
    args = {"instrument_id": KITE, "strategy_version": EC, **WORDS}
    r = run("propose_plan", "coordinator", args, ready(desk), desk)
    assert r.terminal is not None and r.terminal[0] != "STALE_SNAPSHOT"
    assert "PAUSED" in r.terminal[1] and "account paused" in r.terminal[1]


def test_a_terms_mismatch_validation_ends_terms_invalid():
    desk = Desk()
    err = ApiError(422, "VALIDATION", "TERMS_MISMATCH: the proposal differs (quantity).")
    desk.submit_plan = lambda *a: (_ for _ in ()).throw(err)  # type: ignore[method-assign]
    args = {"instrument_id": KITE, "strategy_version": EC, **WORDS}
    r = run("propose_plan", "coordinator", args, ready(desk), desk)
    assert r.terminal is not None and r.terminal[0] == "TERMS_INVALID"


def test_scoring_or_sizing_again_clears_the_challenge():
    desk = Desk()
    state = ready(desk, objection="thin liquidity")
    for name, args in [
        ("screen_and_score", {}),
        ("size_preview", {"instrument_id": KITE, "strategy_version": EC}),
    ]:
        r = run(name, "coordinator", args, state, desk)
        assert not r.error
        assert r.updates["challenged"] is False and r.updates["objection"] is None
    after = {**state, **r.updates}
    p = run(
        "propose_plan",
        "coordinator",
        {"instrument_id": KITE, "strategy_version": EC, **WORDS},
        after,
        desk,
    )
    assert p.error and "challenger" in p.content["message"]


def test_an_admitted_status_with_an_abstained_run_does_not_end_proposed():
    class RunAbstained(Desk):
        def submit_plan(self, plan: Any, envelope: Any) -> dict[str, Any]:
            return {"decision_id": "d", "status": "auto_authorized", "run_status": "Abstained"}

    desk = RunAbstained()
    args = {"instrument_id": KITE, "strategy_version": EC, **WORDS}
    r = run("propose_plan", "coordinator", args, ready(desk), desk)
    assert r.terminal is not None and r.terminal[0] == "POLICY_REJECTED"


def test_submit_refusal_codes():
    from research_worker.autonomy.tools import submit_refusal

    def code(c: str) -> str:
        return submit_refusal(ApiError(422, c, "m"))

    assert code("PAUSED") == code("LIVE_DISABLED") == code("POLICY_REJECTED") == "POLICY_REJECTED"
    assert code("EXPIRED") == code("REQUOTE_REQUIRED") == "STALE_SNAPSHOT"
    assert code("VALIDATION") == code("SOMETHING_NEW") == "TERMS_INVALID"


def test_an_unattended_team_is_never_offered_ask_human():
    from langgraph.checkpoint.memory import InMemorySaver

    from research_worker.autonomy.team import Limits, compiled_team, start
    from research_worker.autonomy.turns import ScriptedTurns, ToolCall, Turn

    seen: list[set[str]] = []

    class Recording(ScriptedTurns):
        def next_turn(self, role: str, messages: list[dict], tools: list[dict], step: int) -> Turn:
            seen.append({t["name"] for t in tools})
            return super().next_turn(role, messages, tools, step)

    stop = Turn(
        tool_calls=[
            ToolCall(id="a", name="abstain", args={"reason_code": "NO_TRADE", "message": "x"})
        ]
    )
    for unattended in (False, True):
        graph = compiled_team(
            Recording({"coordinator": [stop]}),
            Desk(),
            InMemorySaver(),
            clock=lambda: 0.0,
            unattended=unattended,  # type: ignore[arg-type]
        )
        graph.invoke(
            start("go", Limits(), now=0.0), {"configurable": {"thread_id": str(unattended)}}
        )
    assert "ask_human" in seen[0] and "ask_human" not in seen[1]
