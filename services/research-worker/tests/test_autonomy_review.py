"""The outcome review: one reviewer wake per run, submitted exactly once, in every ordering."""

from types import SimpleNamespace
from typing import Any

import pytest
from conftest import make_settings
from langgraph.checkpoint.memory import InMemorySaver
from test_autonomy_backend import make_ctx
from test_autonomy_watch import POSITION, WApi, entered, wake

from research_worker.api_client import ApiError
from research_worker.autonomy import dispatch
from research_worker.autonomy.tools import Call, run_tool
from research_worker.gateway.registry import Gateway


@pytest.fixture(autouse=True)
def team_on(monkeypatch):
    monkeypatch.setenv(dispatch.FLAG, "enabled")
    monkeypatch.delenv("DESK_TEAM_FIXTURE_EXIT", raising=False)


class RApi(WApi):
    def __init__(self, ctx: Any) -> None:
        super().__init__(ctx)
        self.answers: dict[str, str] = {}
        self.reviews: list[Any] = []
        self.submit_error: ApiError | None = None

    def ask_team_question(self, tenant_id, run_id, question):
        self.asked.append(question)
        qid = question["question_id"]
        if qid in self.answers:
            return {"question_id": qid, "status": "answered", "answer": self.answers[qid]}
        return {"question_id": qid, "status": "open"}

    def submit_outcome_review(self, tenant_id, run_id, ticket):
        self.reviews.append(ticket)
        if self.submit_error:
            raise self.submit_error
        return {"revision": 2, "status": "final"}


def team_run(position: dict[str, Any] | None = POSITION) -> tuple[RApi, InMemorySaver]:
    api0, saver = entered(position)
    api = RApi(api0.ctx)
    api.position = position
    api.submitted = api0.submitted
    return api, saver


def args(api: RApi, saver: InMemorySaver, provider: str = "fixture"):
    s = make_settings(provider=provider)
    return (api, Gateway(api, s), s, saver, api.ctx.tenant_id, api.ctx.run_id, 1)  # type: ignore[arg-type]


def review(api: RApi, saver: InMemorySaver) -> bool:
    return dispatch.review_run(*args(api, saver))


def answer(api: RApi, saver: InMemorySaver, qid: str) -> bool:
    return dispatch.answer_run(*args(api, saver), {"question_id": qid})


def asking(*questions: str):
    """A monitor that asks each question in turn, then finishes holding."""

    real = dispatch.fixture_script

    def script(backend):
        s = real(backend)
        steps: list[Any] = [
            dispatch.call(
                "position_monitor", n, "ask_human", question=q, options=["Hold", "Exit"],
                default="Hold",
            )
            for n, q in enumerate(questions)
        ]  # fmt: skip
        steps.append(dispatch.call("position_monitor", len(questions), "finish", summary="held"))
        s["position_monitor"] = steps
        return s

    return script


# --- the plain review ---------------------------------------------------------------------


def test_a_team_run_then_review_submits_one_ticket_naming_the_instrument():
    api, saver = team_run()
    assert review(api, saver) is True
    assert len(api.reviews) == 1 and api.reviews[0] and "SYN:KITE" in api.reviews[0]


def test_no_team_thread_is_not_ours_and_calls_nothing():
    api = RApi(make_ctx())
    assert review(api, InMemorySaver()) is False
    assert api.reviews == [] and api.exits == []


def test_a_reviewer_that_writes_nothing_submits_none(monkeypatch):
    real = dispatch.fixture_script

    def script(backend):
        s = real(backend)
        s["outcome_reviewer"] = [dispatch.call("outcome_reviewer", 0, "finish", summary="x")]
        return s

    api, saver = team_run()
    monkeypatch.setattr(dispatch, "fixture_script", script)
    assert review(api, saver) is True
    assert api.reviews == [None]


def test_a_server_fault_on_submit_raises_and_the_retry_resubmits_the_same_ticket(monkeypatch):
    turns: list[int] = []
    real = dispatch.fixture_script

    def script(backend):
        s = real(backend)
        first, second = s["outcome_reviewer"]

        def counted(messages):
            turns.append(1)
            return second(messages)

        s["outcome_reviewer"] = [first, counted]
        return s

    api, saver = team_run()
    monkeypatch.setattr(dispatch, "fixture_script", script)
    api.submit_error = ApiError(503, "UNAVAILABLE", "later")
    with pytest.raises(ApiError):
        review(api, saver)
    api.submit_error = None
    assert review(api, saver) is True
    assert len(api.reviews) == 2 and api.reviews[0] == api.reviews[1] and api.reviews[0]
    assert len(turns) == 1  # the reviewer ran once


def test_a_refusal_422_from_the_desk_does_not_fail_the_job():
    api, saver = team_run()
    api.submit_error = ApiError(422, "REFUSED", "already final")
    assert review(api, saver) is True


def test_no_model_still_records_an_empty_review_so_the_receipt_finalises(monkeypatch):
    api, saver = team_run()
    monkeypatch.setattr(dispatch, "live_model", lambda *a: None)
    assert dispatch.review_run(*args(api, saver, provider="profile")) is True
    assert api.reviews == [None]


def test_it_works_with_the_team_flag_unset_afterwards(monkeypatch):
    api, saver = team_run()
    monkeypatch.delenv(dispatch.FLAG, raising=False)
    assert review(api, saver) is True
    assert len(api.reviews) == 1 and api.reviews[0]


def test_a_review_after_a_finished_watch_wake_runs_a_fresh_reviewer():
    api, saver = team_run()
    assert wake(api, saver) is True
    assert review(api, saver) is True
    assert len(api.reviews) == 1 and api.reviews[0].startswith("Reviewed")
    # a late retry of the watch job leaves the review's thread alone
    cfg: Any = {"configurable": {"thread_id": f"{api.ctx.run_id}:team"}}
    before = saver.get_tuple(cfg)
    assert wake(api, saver) is True
    after = saver.get_tuple(cfg)
    assert before is not None and after is not None and after.config == before.config
    assert len(api.reviews) == 1


# --- the review is never the monitor's wake -------------------------------------------------


def test_a_review_queued_behind_a_monitor_question_is_submitted_once(monkeypatch):
    monkeypatch.setattr(dispatch, "fixture_script", asking("first?", "second?"))
    api, saver = team_run()
    assert dispatch.watch_run(*args(api, saver))
    q1 = api.asked[-1]["question_id"]
    api.answers[q1] = "Hold"  # the position closed; a person answers q1; run.review waits behind
    assert answer(api, saver, q1)
    q2 = api.asked[-1]["question_id"]
    assert q2 != q1
    # run.review is the oldest job now: the monitor's question is moot, the reviewer runs
    assert review(api, saver) is True
    assert len(api.reviews) == 1 and api.reviews[0].startswith("Reviewed")
    # q2's own timeout job runs last: it must not submit again
    assert answer(api, saver, q2) is True
    assert len(api.reviews) == 1


def test_a_review_while_the_monitor_waits_on_a_question_applies_its_default(monkeypatch):
    monkeypatch.setattr(dispatch, "fixture_script", asking("first?"))
    api, saver = team_run()
    assert dispatch.watch_run(*args(api, saver))
    q1 = api.asked[-1]["question_id"]
    assert review(api, saver) is True
    assert len(api.reviews) == 1 and api.reviews[0].startswith("Reviewed")
    assert answer(api, saver, q1) is True  # the late answer for the moot question
    assert len(api.reviews) == 1


def test_a_monitor_that_died_mid_wake_is_finished_before_the_reviewer_runs(monkeypatch):
    monkeypatch.setenv("DESK_TEAM_FIXTURE_EXIT", "all")
    api, saver = team_run()
    api.exit_error = ApiError(503, "UNAVAILABLE", "later")
    with pytest.raises(ApiError):
        wake(api, saver)  # the worker died inside the wake
    api.exit_error = None
    assert review(api, saver) is True
    assert len(api.reviews) == 1
    assert api.reviews[0].startswith("Reviewed")  # the reviewer's text, not the monitor's frames


# --- the write_review tool -----------------------------------------------------------------


def write(role: str, text: Any):
    return run_tool(
        "write_review",
        Call(role=role, args={"text": text}, state={}, backend=None),  # type: ignore[arg-type]
    )


def test_write_review_is_the_reviewers_alone_and_bounded():
    assert write("outcome_reviewer", "x" * 600).error is False
    assert write("outcome_reviewer", "x" * 601).error
    assert write("outcome_reviewer", "").error
    assert write("outcome_reviewer", "   ").error
    for role in ("position_monitor", "coordinator", "challenger"):
        assert write(role, "a review").error


# --- the worker routes run.review ------------------------------------------------------------


def test_the_worker_routes_run_review_to_the_team():
    from research_worker.cli import Worker

    api, saver = team_run()
    s = make_settings()
    worker = Worker(s, api, None, SimpleNamespace(checkpointer=saver), Gateway(api, s))  # type: ignore[arg-type]
    job = SimpleNamespace(
        kind="run.review", tenant_id=api.ctx.tenant_id, run_id=api.ctx.run_id, lease_epoch=1
    )
    assert worker.team_started(job) is True  # type: ignore[arg-type]
    assert len(api.reviews) == 1
