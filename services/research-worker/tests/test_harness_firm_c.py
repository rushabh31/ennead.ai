"""Firm review #8: a run that will abstain on Rust's score spends no model turn.

With a real provider, the fixed graph and the autonomous team ask Rust to score and size the
run before any reservation or model call; a run with no eligible pair (no model support, a failing
gate, a zero size) abstains with NO_ELIGIBLE_SCORE and leaves no reservation or attempt. The
fixture provider keeps its recorded order (tests and replays depend on it).
"""

import uuid

import pytest
from conftest import RUN_ID, TENANT, make_settings
from langgraph.checkpoint.memory import InMemorySaver

from research_worker.autonomy import dispatch
from research_worker.cli import execute_job
from research_worker.gateway.registry import Gateway, parse_faults
from research_worker.graph.build import compiled
from research_worker.jobs import Job


class NoModel:
    """An adapter factory that fails the test if any model is ever asked for."""

    def __init__(self) -> None:
        self.asked = 0

    def __call__(self, *a, **k):
        self.asked += 1
        raise AssertionError("a model was asked for on a run that cannot qualify")


def start_job() -> Job:
    return Job(
        job_id=1,
        tenant_id=uuid.UUID(TENANT),
        run_id=uuid.UUID(RUN_ID),
        kind="run.start",
        payload={},
        lease_epoch=3,
    )


def test_fixed_graph_with_a_real_provider_abstains_before_any_model_turn(desk, api):
    desk.selected = False  # Rust selects no pair (e.g. every pair NO_MODEL_SUPPORT)
    spy = NoModel()
    gateway = Gateway(api, make_settings(provider="profile"), faults=parse_faults(""), adapters=spy)
    graph = compiled(InMemorySaver(), api=api, gateway=gateway)
    assert execute_job(graph, start_job()) == "done"
    assert [a["reason_code"] for a in desk.abstentions] == ["NO_ELIGIBLE_SCORE"]
    assert desk.proposals == []
    assert spy.asked == 0
    assert desk.reservations == {}
    assert desk.attempts == {}
    assert desk.event_list() == []


def test_fixed_graph_with_the_fixture_provider_keeps_its_order(desk, api):
    desk.selected = False
    gateway = Gateway(api, make_settings(), faults=parse_faults(""))
    graph = compiled(InMemorySaver(), api=api, gateway=gateway)
    execute_job(graph, start_job())
    assert [a["reason_code"] for a in desk.abstentions] == ["NO_ELIGIBLE_SCORE"]
    # the recorded coordinator turn still runs first, as before
    assert "coordinator" in [a["role"] for a in desk.attempts.values()]


def test_team_with_a_real_provider_abstains_before_any_model_turn(desk, api, monkeypatch):
    desk.selected = False
    monkeypatch.setenv(dispatch.FLAG, "enabled")
    built: list[bool] = []

    def no_live_model(*a, **k):
        built.append(True)
        raise AssertionError("the team's model was built on a run that cannot qualify")

    monkeypatch.setattr(dispatch, "live_model", no_live_model)
    gateway = Gateway(api, make_settings(provider="profile"), faults=parse_faults(""))
    taken = dispatch.start_run(
        api,
        gateway,
        make_settings(provider="profile"),
        InMemorySaver(),
        uuid.UUID(TENANT),
        uuid.UUID(RUN_ID),
        3,
    )
    assert taken is True  # the team owned the run and ended it
    assert built == []
    assert [a["reason_code"] for a in desk.abstentions] == ["NO_ELIGIBLE_SCORE"]
    assert desk.reservations == {}
    assert desk.attempts == {}


@pytest.mark.parametrize("provider", ["fixture"])
def test_team_with_the_fixture_provider_is_unchanged(desk, api, monkeypatch, provider):
    desk.selected = False
    monkeypatch.setenv(dispatch.FLAG, "enabled")
    settings = make_settings(provider=provider)
    gateway = Gateway(api, settings, faults=parse_faults(""))
    assert dispatch.start_run(
        api, gateway, settings, InMemorySaver(), uuid.UUID(TENANT), uuid.UUID(RUN_ID), 3
    )
    # the scripted desk scores, finds nothing and abstains itself, as before
    assert [a["reason_code"] for a in desk.abstentions] == ["NO_ELIGIBLE_SCORE"]
