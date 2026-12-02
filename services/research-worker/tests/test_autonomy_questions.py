"""Team questions: the worker posts a question and parks; an answer or timeout job resumes it."""

from typing import Any

import pytest
from conftest import make_settings
from langgraph.checkpoint.memory import InMemorySaver
from test_autonomy_backend import make_ctx
from test_autonomy_dispatch import Api

from research_worker.api_client import ApiError
from research_worker.autonomy import dispatch
from research_worker.gateway.registry import Gateway


class QApi(Api):
    def __init__(self, ctx: Any) -> None:
        super().__init__(ctx)
        self.asked: list[dict[str, Any]] = []
        self.reply: dict[str, Any] | None = None  # what the server says about a posted question
        self.error: ApiError | None = None
        self.stored: dict[str, dict[str, Any]] = {}  # the desk's record, by question id

    def ask_team_question(self, tenant_id, run_id, question):
        self.asked.append(question)
        if self.error:
            raise self.error
        qid = question["question_id"]
        return self.stored.get(qid) or self.reply or {"question_id": qid, "status": "open"}


@pytest.fixture(autouse=True)
def hard_challenger(monkeypatch):
    """A desk whose challenger objects hard, so proposing needs a person's override."""
    real = dispatch.fixture_script

    def script(backend):
        s = real(backend)
        s["challenger"] = [
            dispatch.call("challenger", 0, "read_evidence"),
            dispatch.call("challenger", 1, "finish", summary="Weak setup.", severity="hard"),
        ]
        return s

    monkeypatch.setattr(dispatch, "fixture_script", script)
    monkeypatch.setenv(dispatch.FLAG, "enabled")


def go_start(api: QApi, saver: InMemorySaver) -> bool:
    settings = make_settings()
    return dispatch.start_run(
        api,
        Gateway(api, settings),
        settings,
        saver,
        api.ctx.tenant_id,
        api.ctx.run_id,
        1,  # type: ignore[arg-type]
    )


def go_answer(api: QApi, saver: InMemorySaver, payload: dict[str, Any]) -> bool:
    """The question's job runs after the desk recorded an answer (or the deadline passed)."""
    qid = payload["question_id"]
    record: dict[str, Any] = {"question_id": qid, "status": "answered"}
    if "answer" in payload:
        record["answer"] = payload["answer"]
    else:
        record["timed_out"] = True
    api.stored.setdefault(qid, record)
    settings = make_settings()
    return dispatch.answer_run(
        api,
        Gateway(api, settings),
        settings,
        saver,
        api.ctx.tenant_id,
        api.ctx.run_id,
        1,
        payload,  # type: ignore[arg-type]
    )


def parked() -> tuple[QApi, InMemorySaver, str]:
    api, saver = QApi(make_ctx()), InMemorySaver()
    assert go_start(api, saver) is True
    return api, saver, api.asked[0]["question_id"]


def test_the_question_is_posted_and_the_job_finishes_without_resuming():
    api, _saver, qid = parked()
    q = api.asked[0]
    assert len(api.asked) == 1 and q["kind"] == "override_objection"
    assert q["options"] == ["Propose anyway", "Stand down"] and q["default"] == "Stand down"
    assert qid.startswith("q-") and q["deadline_s"] > 0 and q.get("plan_digest")
    assert api.submitted == [] and api.abstained == []


def test_an_approving_answer_resumes_and_the_team_proposes():
    api, saver, qid = parked()
    assert go_answer(api, saver, {"question_id": qid, "answer": "Propose anyway"}) is True
    assert len(api.submitted) == 1 and api.abstained == []


def test_stand_down_abstains():
    api, saver, qid = parked()
    assert go_answer(api, saver, {"question_id": qid, "answer": "Stand down"}) is True
    assert api.submitted == [] and len(api.abstained) == 1


def test_a_timeout_job_applies_the_default():
    api, saver, qid = parked()
    assert go_answer(api, saver, {"question_id": qid, "timed_out": True}) is True
    assert api.submitted == [] and len(api.abstained) == 1


def test_a_stale_answer_for_another_question_is_a_noop():
    api, saver, qid = parked()
    assert go_answer(api, saver, {"question_id": "q-old", "answer": "Propose anyway"}) is True
    assert api.submitted == [] and api.abstained == []
    assert {q["question_id"] for q in api.asked} == {qid}  # re-posting is idempotent
    # the real question is still open and can be answered
    assert go_answer(api, saver, {"question_id": qid, "answer": "Propose anyway"}) is True
    assert len(api.submitted) == 1


def test_a_timeout_after_the_person_answered_is_a_noop():
    api, saver, qid = parked()
    go_answer(api, saver, {"question_id": qid, "answer": "Propose anyway"})
    assert go_answer(api, saver, {"question_id": qid, "timed_out": True}) is True
    assert len(api.submitted) == 1 and api.abstained == []


def test_a_run_without_a_team_thread_is_not_ours():
    api = QApi(make_ctx())
    assert go_answer(api, InMemorySaver(), {"question_id": "q-x", "timed_out": True}) is False


def test_an_already_answered_question_resumes_at_once():
    api, saver = QApi(make_ctx()), InMemorySaver()

    def ask(tenant_id, run_id, question):
        api.asked.append(question)
        return {
            "question_id": question["question_id"],
            "status": "answered",
            "answer": "Propose anyway",
        }

    api.ask_team_question = ask  # type: ignore[method-assign]
    assert go_start(api, saver) is True
    assert len(api.submitted) == 1


def test_an_answered_by_timeout_question_applies_the_default_at_once():
    api, saver = QApi(make_ctx()), InMemorySaver()
    api.reply = {
        "question_id": "x",
        "status": "answered",
        "answer": "Stand down",
        "timed_out": True,
    }
    assert go_start(api, saver) is True
    assert api.submitted == [] and len(api.abstained) == 1


@pytest.mark.parametrize("status", [404, 405])
def test_an_older_server_without_the_channel_gets_the_default(status):
    api, saver = QApi(make_ctx()), InMemorySaver()
    api.error = ApiError(status, "NOT_FOUND", "no route")
    assert go_start(api, saver) is True
    assert api.submitted == [] and len(api.abstained) == 1


def test_other_server_errors_fail_the_job_so_it_retries():
    api, saver = QApi(make_ctx()), InMemorySaver()
    api.error = ApiError(503, "UNAVAILABLE", "later")
    with pytest.raises(ApiError):
        go_start(api, saver)
    api.error = None
    assert go_start(api, saver) is True  # the retry re-posts the same question
    assert len(api.asked) == 2 and api.asked[0]["question_id"] == api.asked[1]["question_id"]


def test_a_failure_after_the_resume_is_retried_and_posts_the_next_question(monkeypatch):
    """Scenario A: the resume works, the team pauses on a second question, posting it fails."""
    real = dispatch.fixture_script

    def asks_again(backend):
        s = real(backend)
        s["coordinator"][5] = dispatch.call(
            "coordinator",
            5,
            "ask_human",
            question="Go on?",
            options=["Yes", "No"],
            default="No",
        )
        return s

    monkeypatch.setattr(dispatch, "fixture_script", asks_again)
    api, saver, qid = parked()
    api.stored[qid] = {"question_id": qid, "status": "answered", "answer": "Propose anyway"}
    real_post = dispatch._post

    def flaky(api_, ctx, question):
        if question["question_id"] != qid:
            raise ApiError(503, "UNAVAILABLE", "later")
        return real_post(api_, ctx, question)

    payload = {"question_id": qid, "answer": "Propose anyway"}
    monkeypatch.setattr(dispatch, "_post", flaky)
    with pytest.raises(ApiError):
        go_answer(api, saver, payload)
    monkeypatch.setattr(dispatch, "_post", real_post)
    asked_before = len(api.asked)
    assert go_answer(api, saver, payload) is True
    second = [q for q in api.asked[asked_before:] if q["question_id"] != qid]
    assert second and "Go on?" in second[0]["question"]  # the second question reached the desk


def test_an_abstain_that_failed_is_repeated_on_the_retry():
    """Scenario B: the person stood down, abstain_run raised a 5xx; the job retries."""
    api, saver, qid = parked()
    real_abstain = api.abstain_run
    fail = {"on": True}

    def abstain(tenant_id, run_id, code, message):
        if fail["on"]:
            raise ApiError(503, "UNAVAILABLE", "later")
        real_abstain(tenant_id, run_id, code, message)

    api.abstain_run = abstain  # type: ignore[method-assign]
    payload = {"question_id": qid, "answer": "Stand down"}
    with pytest.raises(ApiError):
        go_answer(api, saver, payload)
    assert api.abstained == []
    fail["on"] = False
    assert go_answer(api, saver, payload) is True
    assert len(api.abstained) == 1 and api.submitted == []


@pytest.mark.parametrize("status", [404, 405])
def test_without_a_question_channel_the_payload_never_decides(status):
    api, saver, qid = parked()
    api.error = ApiError(status, "NOT_FOUND", "no route")
    assert go_answer(api, saver, {"question_id": qid, "answer": "Propose anyway"}) is True
    assert api.submitted == [] and len(api.abstained) == 1


def test_the_worker_treats_run_answer_as_a_noop_without_a_team_thread(monkeypatch):
    from types import SimpleNamespace
    from uuid import uuid4

    from research_worker.cli import Worker

    api = QApi(make_ctx())
    graph = SimpleNamespace(checkpointer=InMemorySaver())
    worker = Worker(make_settings(), api, None, graph, None)  # type: ignore[arg-type]
    job = SimpleNamespace(
        kind="run.answer",
        tenant_id=api.ctx.tenant_id,
        run_id=api.ctx.run_id,
        lease_epoch=1,
        payload={"question_id": "q-x", "timed_out": True},
    )
    assert worker.team_started(job) is True  # type: ignore[arg-type]
    graph.checkpointer = None  # type: ignore[assignment]
    assert worker.team_started(job) is True  # type: ignore[arg-type]
    _ = uuid4


def test_the_job_fails_and_retries_while_the_desk_still_shows_the_question_open():
    api, saver, qid = parked()
    api.stored[qid] = {"question_id": qid, "status": "open"}
    with pytest.raises(RuntimeError, match="still open"):
        go_answer(api, saver, {"question_id": qid, "timed_out": True})
    assert api.submitted == [] and api.abstained == []


def test_the_desks_record_wins_over_the_jobs_payload():
    """The job is the timeout job released early: its payload says timed out, the desk says yes."""
    api, saver, qid = parked()
    api.stored[qid] = {"question_id": qid, "status": "answered", "answer": "Propose anyway"}
    assert go_answer(api, saver, {"question_id": qid, "timed_out": True}) is True
    assert len(api.submitted) == 1 and api.abstained == []
