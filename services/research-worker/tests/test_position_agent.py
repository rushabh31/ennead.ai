"""The paper position agent (P1): on a paper Market run's `run.watch` it reads the frame and sends
at most one exit intent naming a registered policy id and the frame's generation. Never a price or
a quantity; a refusal or a stale frame is dropped, never retried on the old frame."""

from types import SimpleNamespace
from typing import Any
from uuid import UUID, uuid4

import pytest
from conftest import make_settings
from pydantic import ValidationError
from test_autonomy_backend import make_ctx

from research_worker import position_agent as agent
from research_worker.api_client import ApiError
from research_worker.models import MonitorOutput

EPISODE = uuid4()


def frame(**over: Any) -> dict[str, Any]:
    base: dict[str, Any] = {
        "episode_id": str(EPISODE),
        "run_id": str(uuid4()),
        "instrument_id": "AAPL",
        "controller": "agent",
        "position_generation": 4,
        "held_qty": 10,
        "pending_exit_qty": 0,
        "avg_cost": "189.30",
        "stop": "188.10",
        "scale_out_trigger": "190.50",
        "final_target": None,
        "mark": "189.80",
        "tick": "0.01",
    }
    return {**base, **over}


class Api:
    def __init__(self, f: dict[str, Any] | None = None, refuse: ApiError | None = None):
        self.f, self.refuse = f or frame(), refuse
        self.sent: list[tuple[UUID, dict[str, Any]]] = []

    def get_position_frame(self, tenant_id: UUID, run_id: UUID) -> dict[str, Any]:
        if isinstance(self.f, ApiError):
            raise self.f
        return self.f

    def submit_exit_intent(
        self, tenant_id: UUID, episode_id: UUID, body: dict[str, Any]
    ) -> dict[str, Any]:
        self.sent.append((episode_id, body))
        if self.refuse:
            raise self.refuse
        return {"status": "Queued", "quantity": 5, **body}


def manage(api: Api, choose: agent.Chooser) -> dict[str, Any] | None:
    return agent.manage(api, uuid4(), uuid4(), choose)  # type: ignore[arg-type]


def test_the_fixture_agent_holds_by_default(monkeypatch):
    monkeypatch.delenv(agent.DRILL, raising=False)
    api = Api()
    assert manage(api, agent.fixture_choice) is None
    assert api.sent == []


def test_a_trim_sends_the_policy_id_and_the_frame_generation_only(monkeypatch):
    monkeypatch.setenv(agent.DRILL, "trim/v1:5000")
    api = Api()
    receipt = manage(api, agent.fixture_choice)
    assert receipt is not None and receipt["status"] == "Queued"
    [(episode, body)] = api.sent
    assert episode == EPISODE
    assert body == {
        "policy": "trim/v1",
        "fraction_bp": 5000,
        "position_generation": 4,
        "key": f"{EPISODE}:4:trim/v1:5000",
        "reason": "Fixture drill: exit policy requested.",
    }
    assert not {"price", "limit_price", "quantity", "stop"} & body.keys()


def test_a_stale_or_refused_intent_is_dropped_not_retried(monkeypatch):
    monkeypatch.setenv(agent.DRILL, "exit-all/v1")
    api = Api(refuse=ApiError(409, "CONFLICT", "STALE_FRAME: read it again."))
    assert manage(api, agent.fixture_choice) is None
    assert len(api.sent) == 1


def test_a_server_fault_fails_the_job(monkeypatch):
    monkeypatch.setenv(agent.DRILL, "exit-all/v1")
    api = Api(refuse=ApiError(503, "UNAVAILABLE", "down"))
    with pytest.raises(ApiError):
        manage(api, agent.fixture_choice)


def test_no_frame_or_nothing_held_sends_nothing(monkeypatch):
    monkeypatch.setenv(agent.DRILL, "exit-all/v1")
    for api in (
        Api(f=ApiError(409, "CONFLICT", "MARKET_ONLY: ...")),  # type: ignore[arg-type]
        Api(f=ApiError(403, "LIVE_DISABLED", "paper only")),  # type: ignore[arg-type]
        Api(f=frame(held_qty=0)),
    ):
        assert manage(api, agent.fixture_choice) is None
        assert api.sent == []


def test_a_choice_carries_no_price_and_only_registered_ids():
    with pytest.raises(ValidationError):
        agent.ExitChoice.model_validate({"policy": "momentum_fade/v3", "reason": "x"})
    with pytest.raises(ValidationError):
        agent.ExitChoice.model_validate({"policy": "trim/v1", "fraction_bp": 3000, "reason": "x"})
    with pytest.raises(ValidationError):
        agent.ExitChoice.model_validate(
            {"policy": "exit-all/v1", "reason": "x", "limit_price": "189.30"}
        )


def test_the_monitor_action_maps_to_a_registered_policy():
    def out(action: str) -> MonitorOutput:
        return MonitorOutput.model_validate(
            {"kind": "position_monitor", "explanation": "Fading.", "requested_action": action}
        )

    assert agent.choice_from_monitor(out("none")) is None
    exit_all = agent.choice_from_monitor(out("exit_review"))
    tighten = agent.choice_from_monitor(out("tighten_protection"))
    assert exit_all is not None and exit_all.policy == "exit-all/v1"
    assert tighten is not None and tighten.policy == "tighten-to-breakeven/v1"


def test_the_worker_runs_the_agent_on_paper_market_watch_only(monkeypatch):
    from research_worker.cli import Worker

    monkeypatch.setenv(agent.DRILL, "exit-all/v1")
    calls: list[str] = []
    lines: list[tuple[str, str]] = []
    monkeypatch.setattr(agent, "manage", lambda *a: calls.append("manage"))
    market = make_ctx(run_source="market", market_symbol="AAPL", fixture=None)
    for ctx, kind, expected in [
        (market, "run.watch", True),
        (market, "run.review", False),
        (make_ctx(), "run.watch", False),
        (
            make_ctx(run_source="market", market_symbol="AAPL", fixture=None, environment="live"),
            "run.watch",
            False,
        ),
    ]:
        api = SimpleNamespace(
            get_run_context=lambda t, r, c=ctx: c,
            record_no_model_call=lambda t, r, role, code: lines.append((role, code)),
        )
        worker = Worker(make_settings(), api, None, SimpleNamespace(), None)  # type: ignore[arg-type]
        job = SimpleNamespace(kind=kind, tenant_id=uuid4(), run_id=uuid4(), lease_epoch=1)
        assert worker.position_agent(job) is expected  # type: ignore[arg-type]
    assert calls == ["manage"]
    # the fixture path keeps the monitor's lane line: why no model call was made
    assert lines == [("position_monitor", "fixture_provider")]


def real_monitor_ctx() -> Any:
    ctx = make_ctx(run_source="market", market_symbol="AAPL", fixture=None)
    profiles = [
        p.model_copy(update={"credential_method": "vault"}) if p.role == "position_monitor" else p
        for p in ctx.profiles
    ]
    return ctx.model_copy(update={"profiles": profiles})


def monitor_chooser(monkeypatch: pytest.MonkeyPatch, call: Any) -> tuple[agent.Chooser, list]:
    """The chooser the worker builds for a real monitor profile, with `Nodes.call` stubbed."""
    from research_worker import cli

    monkeypatch.delenv(agent.DRILL, raising=False)
    chosen: list[agent.Chooser] = []
    recorded: list[tuple[str, str]] = []
    monkeypatch.setattr(agent, "manage", lambda api, t, r, choose: chosen.append(choose))
    monkeypatch.setattr(cli.Nodes, "call", call)
    monkeypatch.setattr(cli.Nodes, "append", lambda *a: None)
    ctx = real_monitor_ctx()
    api = SimpleNamespace(
        get_run_context=lambda t, r: ctx,
        record_no_model_call=lambda t, r, role, code: recorded.append((role, code)),
    )
    worker = cli.Worker(make_settings(provider="profile"), api, None, SimpleNamespace(), None)  # type: ignore[arg-type]
    job = SimpleNamespace(kind="run.watch", tenant_id=uuid4(), run_id=uuid4(), lease_epoch=1)
    assert worker.position_agent(job) is True  # type: ignore[arg-type]
    [choose] = chosen
    assert choose is not agent.fixture_choice
    return choose, recorded


def test_a_real_monitor_call_picks_the_policy_from_the_frame(monkeypatch):
    seen: list[dict[str, Any]] = []

    def call(self: Any, ctx: Any, role: str, config: Any, **kw: Any) -> tuple[Any, dict]:
        assert role == "position_monitor"
        seen.append(kw["tool_facts"]["position_frame"])
        body = MonitorOutput.model_validate(
            {
                "kind": "position_monitor",
                "explanation": "Fading.",
                "requested_action": "exit_review",
            }
        )
        return SimpleNamespace(output=body), {}

    choose, recorded = monitor_chooser(monkeypatch, call)
    f = frame()
    choice = choose(f)
    assert choice is not None and choice.policy == "exit-all/v1"
    assert seen == [f]
    assert recorded == []


def test_an_exhausted_budget_holds_and_says_why(monkeypatch):
    from research_worker.gateway.base import Abstain

    def call(self: Any, *a: Any, **kw: Any) -> Any:
        raise Abstain("BUDGET_EXHAUSTED", "budget exhausted")

    choose, recorded = monitor_chooser(monkeypatch, call)
    assert choose(frame()) is None
    assert recorded == [("position_monitor", "budget_exhausted")]


def test_a_malformed_drill_holds(monkeypatch):
    for drill in (
        "momentum_fade/v3",
        "trim/v1:abc",
        "trim/v1:3000",
        "trim/v1:50%",
        "exit-all/v1:2500",
        "trim/v1",
    ):
        monkeypatch.setenv(agent.DRILL, drill)
        api = Api()
        assert manage(api, agent.fixture_choice) is None, drill
        assert api.sent == []
