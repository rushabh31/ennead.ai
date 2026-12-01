"""The runner turns every team ending into a server action, and resumes on its own thread."""

from decimal import Decimal
from typing import Any

from conftest import FakeDesk, make_settings
from langgraph.checkpoint.memory import InMemorySaver

from research_worker.api_client import ApiError
from research_worker.autonomy.runner import limits_for, run_team, thread_id
from research_worker.autonomy.turns import ScriptedTurns, ToolCall, Turn
from research_worker.gateway.registry import Gateway
from research_worker.models import RunContext


def ctx(**over: Any) -> RunContext:
    desk = FakeDesk()
    desk.calls.append(("score", "", {}))
    return RunContext.model_validate({**desk.context(), **over})


class Api:
    def __init__(self, refuse: int | None = None):
        self.abstained: list[tuple[str, str]] = []
        self.refuse = refuse

    def abstain_run(self, tenant_id, run_id, code, message):
        if self.refuse:
            raise ApiError(self.refuse, "CONFLICT", "run already closed")
        self.abstained.append((code, message))


class Backend:
    """Never reached by these scripts except where stated."""

    def __getattr__(self, name):
        raise AssertionError(f"backend.{name} should not be called")


def tc(name: str, **args: Any) -> Turn:
    return Turn(tool_calls=[ToolCall(id=f"{name}-1", name=name, args=args)], cost=Decimal("0.01"))


def go(script, api=None, saver=None, answer=None, c=None):
    api = api or Api()
    c = c or ctx()
    out = run_team(
        api,  # type: ignore[arg-type]
        Gateway(api, make_settings()),  # type: ignore[arg-type]
        c,
        ScriptedTurns(script),
        saver or InMemorySaver(),
        answer=answer,
        backend=Backend(),  # type: ignore[arg-type]
        clock=lambda: 0.0,
    )
    return out, api


def test_an_abstaining_desk_head_abstains_the_run_with_a_contract_code():
    out, api = go(
        {"coordinator": [tc("abstain", reason_code="NO_TRADE", message="Evidence too thin.")]}
    )
    assert out.status == "abstained" and out.reason == "NO_ELIGIBLE_SCORE"
    assert api.abstained == [("NO_ELIGIBLE_SCORE", "NO_TRADE: Evidence too thin.")]


def test_running_out_of_turns_abstains_as_deadline_instead_of_hanging():
    out, api = go({"coordinator": [tc("note", text="thinking") for _ in range(20)]})
    assert out.status == "abstained" and api.abstained[0][0] == "DEADLINE"


def test_a_question_pauses_and_the_answer_resumes_on_the_team_thread():
    script = {
        "coordinator": [
            tc("ask_human", question="Skip KITE today?", options=["Yes", "No"], default="No"),
            tc("abstain", reason_code="NO_TRADE", message="You asked to skip."),
        ]
    }
    saver, c = InMemorySaver(), ctx()
    out, api = go(script, saver=saver, c=c)
    assert out.status == "awaiting_human" and "Skip KITE today?" in out.question["question"]
    assert api.abstained == []
    out, api = go(
        script,
        saver=saver,
        c=c,
        answer={"answer": "Yes", "question_id": out.question["question_id"]},
    )
    assert out.status == "abstained" and "You asked to skip" in out.message
    assert saver.get_tuple({"configurable": {"thread_id": thread_id(c)}}) is not None


def test_a_closed_run_does_not_crash_the_abstain():
    out, _ = go(
        {"coordinator": [tc("abstain", reason_code="NO_TRADE", message="x")]}, api=Api(refuse=409)
    )
    assert out.status == "abstained"


def test_budget_follows_the_mandate_per_run_cap_never_above_the_default():
    c = ctx()
    tight = c.model_copy(
        update={"mandate": c.mandate.model_copy(update={"per_run_model_cap": Decimal("0.10")})}
    )
    assert limits_for(tight).budget == Decimal("0.10")
    loose = c.model_copy(
        update={"mandate": c.mandate.model_copy(update={"per_run_model_cap": Decimal("9.00")})}
    )
    assert limits_for(loose).budget == Decimal("0.40")
