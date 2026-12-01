"""Second invariants review: human replies are bound to their question, the challenger must review
before a proposal, a restart never repeats a paid turn, and spend caps match reservations."""

from decimal import Decimal
from typing import Any

from langgraph.checkpoint.memory import InMemorySaver
from langgraph.types import Command
from test_autonomy import EC, KITE, NEWS, FakeDesk, desk_head_script, plan_args, run, tc

from research_worker.autonomy.team import Limits, compiled_team, start
from research_worker.autonomy.turns import ScriptedTurns, Turn


def reply(out: dict[str, Any], answer: str) -> dict[str, Any]:
    """A reply that names the question it answers, as the UI sends it."""
    return {"answer": answer, "question_id": out["__interrupt__"][0].value["question_id"]}


CHALLENGER_HARD = [tc("read_evidence"), tc("finish", summary="Corrected release.", severity="hard")]
CHALLENGER_OK = [tc("read_evidence"), tc("finish", summary="No objection.", severity="none")]


def test_every_question_carries_an_id():
    script = {
        "coordinator": [
            tc("ask_human", question="Keep going?", options=["Yes", "No"], default="No"),
        ]
    }
    out, *_ = run(script)
    q = out["__interrupt__"][0].value
    assert q["question_id"] and q["kind"] == "question"


def test_a_duplicate_reply_cannot_approve_the_next_gate():
    """B1: the answer to the agent's own question must not carry over to the objection gate."""
    script = {
        "coordinator": [
            tc("delegate", role="challenger", task="Attack this trade."),
            tc("screen_and_score"),
            tc("size_preview", instrument_id=KITE, strategy_version=EC),
            tc(
                "ask_human",
                question="Shall I keep researching?",
                options=["Propose anyway", "Stand down"],
                default="Stand down",
            ),
            tc("propose_plan", **plan_args()),
        ],
        "challenger": CHALLENGER_HARD,
    }
    out, desk, _, graph, cfg = run(script)
    first = reply(out, "Propose anyway")
    out = graph.invoke(Command(resume=first), cfg)
    assert out["__interrupt__"][0].value["kind"] == "override_objection"
    out = graph.invoke(Command(resume=first), cfg)  # duplicate delivery of the first reply
    assert desk.submitted == []
    assert out["terminal"] == "DECLINED_BY_USER"


def test_a_reply_without_an_id_applies_the_safe_default():
    script = {
        "coordinator": [tc("request_budget", amount="0.10", reason="More research.")],
    }
    out, _, _, graph, cfg = run(script)
    assert out["__interrupt__"][0].value["kind"] == "budget"
    out = graph.invoke(Command(resume={"answer": "Approve"}), cfg)
    assert out["budget"] == "0.40"


def test_a_matching_reply_is_honoured():
    script = {
        "coordinator": [
            tc("request_budget", amount="0.10", reason="More research."),
            tc("abstain", reason_code="NO_TRADE", message="done"),
        ],
    }
    out, _, _, graph, cfg = run(script)
    out = graph.invoke(Command(resume=reply(out, "Approve")), cfg)
    assert out["budget"] == "0.50"


def test_proposing_without_the_challenger_is_refused():
    """M1: a desk head that skips the challenger cannot reach submission."""
    out, desk, *_ = run(
        {
            "coordinator": [
                tc("delegate", role="news_analyst", task="Confirm the release."),
                tc("screen_and_score"),
                tc("size_preview", instrument_id=KITE, strategy_version=EC),
                tc("propose_plan", **plan_args()),
                tc("abstain", reason_code="NO_TRADE", message="refused"),
            ],
            "news_analyst": NEWS,
        }
    )
    assert desk.submitted == []
    head = out["frames"][0]["messages"]
    assert any(m["role"] == "tool" and "challenger must review" in m["content"] for m in head)


def test_proposing_after_a_clean_challenge_is_allowed():
    out, desk, *_ = run(
        {
            "coordinator": desk_head_script(tc("propose_plan", **plan_args())),
            "news_analyst": NEWS,
            "challenger": CHALLENGER_OK,
        }
    )
    assert out["terminal"] == "PROPOSED" and len(desk.submitted) == 1


def test_time_spent_waiting_on_a_person_does_not_count_against_the_deadline():
    """M4: a slow approval must not turn into DEADLINE."""
    now = [0.0]
    script = {
        "coordinator": [
            tc("request_budget", amount="0.10", reason="More research."),
            tc("abstain", reason_code="NO_TRADE", message="done"),
        ],
    }
    graph = compiled_team(ScriptedTurns(script), FakeDesk(), InMemorySaver(), clock=lambda: now[0])
    cfg = {"configurable": {"thread_id": "slow"}}
    out = graph.invoke(start("x", Limits(deadline_s=120), now=0.0), cfg)
    now[0] = 110.0  # the person took 110 of the 120 seconds
    out = graph.invoke(Command(resume=reply(out, "Approve")), cfg)
    now[0] = 115.0
    assert out["terminal"] == "NO_TRADE"


def test_provider_failure_ends_the_run_as_provider_outage():
    from research_worker.gateway.base import ProviderError

    class Down:
        def next_turn(self, role, messages, tools, step) -> Turn:
            raise ProviderError("upstream 503")

    graph = compiled_team(Down(), FakeDesk(), InMemorySaver(), clock=lambda: 0.0)
    out = graph.invoke(start("x", now=0.0), {"configurable": {"thread_id": "down"}})
    assert out["terminal"] == "PROVIDER_OUTAGE"


def test_a_zero_model_cap_gives_a_zero_budget():
    from conftest import FakeDesk as Ctx

    from research_worker.autonomy.runner import limits_for
    from research_worker.models import RunContext

    desk = Ctx()
    desk.calls.append(("score", "", {}))
    c = RunContext.model_validate(desk.context())
    zero = c.model_copy(
        update={"mandate": c.mandate.model_copy(update={"per_run_model_cap": Decimal(0)})}
    )
    assert limits_for(zero).budget == Decimal(0)
