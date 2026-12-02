"""The position monitor wakes on the entry run's team thread (`run.watch`) and holds or exits."""

from types import SimpleNamespace
from typing import Any

import pytest
from conftest import make_settings
from langgraph.checkpoint.memory import InMemorySaver
from test_autonomy_backend import make_ctx
from test_autonomy_dispatch import Api

from research_worker.api_client import ApiError
from research_worker.autonomy import dispatch
from research_worker.gateway.registry import Gateway

POSITION = {"episode_id": "ep-1", "held_qty": "25", "state": "open", "entry_basis": "50.05"}


class WApi(Api):
    def __init__(self, ctx: Any) -> None:
        super().__init__(ctx)
        self.position: dict[str, Any] | None = None  # what the desk shows at wake time
        self.exits: list[tuple[int, str]] = []
        self.exit_error: ApiError | None = None
        self.asked: list[dict[str, Any]] = []

    def get_run_context(self, tenant_id, run_id):
        return self.ctx.model_copy(update={"position": self.position})

    def request_run_exit(self, tenant_id, run_id, quantity, reason):
        self.exits.append((quantity, reason))
        if self.exit_error:
            raise self.exit_error
        return {"queued": True, "quantity": quantity}

    def ask_team_question(self, tenant_id, run_id, question):
        self.asked.append(question)
        return {"question_id": question["question_id"], "status": "open"}


@pytest.fixture(autouse=True)
def team_on(monkeypatch):
    monkeypatch.setenv(dispatch.FLAG, "enabled")
    monkeypatch.delenv("DESK_TEAM_FIXTURE_EXIT", raising=False)


def entered(position: dict[str, Any] | None = POSITION) -> tuple[WApi, InMemorySaver]:
    api, saver = WApi(make_ctx()), InMemorySaver()
    settings = make_settings()
    assert dispatch.start_run(
        api,
        Gateway(api, settings),
        settings,
        saver,
        api.ctx.tenant_id,
        api.ctx.run_id,
        1,  # type: ignore[arg-type]
    )
    assert len(api.submitted) == 1
    api.position = position
    return api, saver


def wake(api: WApi, saver: InMemorySaver) -> bool:
    settings = make_settings()
    return dispatch.watch_run(
        api,
        Gateway(api, settings),
        settings,
        saver,
        api.ctx.tenant_id,
        api.ctx.run_id,
        1,  # type: ignore[arg-type]
    )


def test_the_wake_holds_by_default():
    api, saver = entered()
    assert wake(api, saver) is True
    assert api.exits == [] and api.abstained == [] and len(api.submitted) == 1


def test_the_drill_exits_exactly_the_shares_held(monkeypatch):
    monkeypatch.setenv("DESK_TEAM_FIXTURE_EXIT", "all")
    api, saver = entered()
    assert wake(api, saver) is True
    assert len(api.exits) == 1 and api.exits[0][0] == 25 and api.exits[0][1]
    assert api.abstained == []


def test_no_position_means_no_exit_and_no_crash(monkeypatch):
    monkeypatch.setenv("DESK_TEAM_FIXTURE_EXIT", "all")
    api, saver = entered(position=None)
    assert wake(api, saver) is True
    assert api.exits == [] and api.abstained == []


@pytest.mark.parametrize("status", [403, 409, 422])
def test_a_refused_exit_is_a_tool_failure_and_the_monitor_finishes(monkeypatch, status):
    monkeypatch.setenv("DESK_TEAM_FIXTURE_EXIT", "all")
    api, saver = entered()
    api.exit_error = ApiError(status, "CONFLICT", "already pending")
    assert wake(api, saver) is True
    assert len(api.exits) == 1 and api.abstained == []


def test_an_exit_refused_on_a_review_mandate_is_no_exit_not_a_failed_run(monkeypatch):
    """W9: the desk takes an agent exit only on Automatic execution. On a mandate a person
    reviews it answers 409 REVIEW_REQUIRED: the monitor reads the refusal and finishes holding;
    the run is neither abstained nor failed, and the wake is not retried."""
    monkeypatch.setenv("DESK_TEAM_FIXTURE_EXIT", "all")
    api, saver = entered()
    api.exit_error = ApiError(
        409, "CONFLICT", "REVIEW_REQUIRED: the mandate is not on Automatic execution."
    )
    assert wake(api, saver) is True
    assert len(api.exits) == 1 and api.abstained == []
    assert len(api.submitted) == 1  # the entry's proposal only: nothing new was proposed


def test_a_server_fault_raises_so_the_job_retries_one_call_per_attempt(monkeypatch):
    monkeypatch.setenv("DESK_TEAM_FIXTURE_EXIT", "all")
    api, saver = entered()
    api.exit_error = ApiError(503, "UNAVAILABLE", "later")
    with pytest.raises(ApiError):
        wake(api, saver)
    assert len(api.exits) == 1
    api.exit_error = None
    assert wake(api, saver) is True  # the retry resumes the wake, it does not start a second one
    assert len(api.exits) == 2 and api.abstained == []


def test_a_run_without_a_team_thread_is_not_ours():
    api = WApi(make_ctx())
    assert wake(api, InMemorySaver()) is False
    assert api.exits == []


def test_a_wake_for_a_team_run_does_not_need_the_flag(monkeypatch):
    api, saver = entered()
    monkeypatch.delenv(dispatch.FLAG, raising=False)
    assert wake(api, saver) is True


def test_the_worker_routes_run_watch_to_the_team(monkeypatch):
    from research_worker.cli import Worker

    monkeypatch.setenv("DESK_TEAM_FIXTURE_EXIT", "all")
    api, saver = entered()
    graph = SimpleNamespace(checkpointer=saver)
    worker = Worker(make_settings(), api, None, graph, Gateway(api, make_settings()))  # type: ignore[arg-type]
    job = SimpleNamespace(
        kind="run.watch", tenant_id=api.ctx.tenant_id, run_id=api.ctx.run_id, lease_epoch=1
    )
    assert worker.team_started(job) is True  # type: ignore[arg-type]
    assert [q for q, _ in api.exits] == [25]


def test_the_worker_leaves_run_watch_for_a_fixed_graph_run():
    from research_worker.cli import Worker

    api = WApi(make_ctx())
    graph = SimpleNamespace(checkpointer=InMemorySaver())
    worker = Worker(make_settings(), api, None, graph, None)  # type: ignore[arg-type]
    job = SimpleNamespace(
        kind="run.watch", tenant_id=api.ctx.tenant_id, run_id=api.ctx.run_id, lease_epoch=1
    )
    assert worker.team_started(job) is False  # type: ignore[arg-type]


def test_a_retried_watch_after_the_wake_finished_does_not_wake_the_monitor_again(monkeypatch):
    monkeypatch.setenv("DESK_TEAM_FIXTURE_EXIT", "all")
    api, saver = entered()
    assert wake(api, saver) is True
    assert len(api.exits) == 1
    # the worker died before the job was completed: the retry must not run the monitor again
    assert wake(api, saver) is True
    assert len(api.exits) == 1 and api.abstained == []
