"""Slice A: the real-run harness's pure decisions (scripts/real-run/fill_run.py). No network."""

import importlib.util
import sys
import types
from pathlib import Path

import pytest

PATH = Path(__file__).resolve().parents[3] / "scripts" / "real-run" / "fill_run.py"


@pytest.fixture
def fr():
    spec = importlib.util.spec_from_file_location("fill_run_under_test", PATH)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def test_may_stop_only_when_flat_and_not_kept(fr):
    assert fr.may_stop(False, [], [])
    assert not fr.may_stop(True, [], [])
    assert not fr.may_stop(False, [{"symbol": "SLB"}], [])
    assert not fr.may_stop(False, [], [{"id": "o1"}])


def test_may_start_needs_every_run_terminal_and_flat(fr):
    done = [{"run_id": "a", "status": "Closed"}, {"run_id": "b", "status": "Declined"}]
    assert fr.may_start(done, True) == (True, "")
    assert not fr.may_start(done, False)[0]
    for busy in (
        "Researching",
        "Review ready",
        "Accepted",
        "Open",
        "Exiting",
        "Partial fill",
        None,
    ):
        ok, why = fr.may_start(done + [{"run_id": "seed", "status": busy}], True)
        assert not ok and "seed" in why


def test_to_decline_only_review_ready(fr):
    runs = [
        {"status": "Review ready", "decision_id": "d1"},
        {"status": "Accepted", "decision_id": "d2"},
        {"status": "Review ready"},
    ]
    assert fr.to_decline(runs) == ["d1"]


def test_team_ran_tells_the_team_from_the_fixed_graph(fr):
    assert fr.team_ran(["coordinator:3f2a9c0b1d4e:1", "news_analyst:aa11bb22cc33:1"])
    assert not fr.team_ran(["coordinator:plan:1", "news_analyst:collect:1"])  # fixed graph
    assert not fr.team_ran([])


def _teardown(fr, monkeypatch, positions, keep=False, alpaca_fails=False):
    calls = []

    def get(path, **_):
        if alpaca_fails:
            raise OSError("down")
        return positions if path == "positions" else []

    monkeypatch.setitem(sys.modules, "alpaca", types.SimpleNamespace(get=get))
    monkeypatch.setattr(fr.subprocess, "run", lambda args, **_: calls.append(args))
    monkeypatch.setattr(fr, "started", True)
    monkeypatch.setattr(fr, "KEEP", keep)
    monkeypatch.setattr(fr, "RUN", "/nonexistent-real-run")
    with pytest.raises(SystemExit) as e:
        fr.teardown("done")
    return e.value.code, calls


def test_teardown_leaves_desk_up_with_exposure(fr, monkeypatch):
    code, calls = _teardown(fr, monkeypatch, [{"symbol": "SLB"}])
    assert code == 1 and calls == []


def test_teardown_fails_closed_when_alpaca_unreadable(fr, monkeypatch):
    code, calls = _teardown(fr, monkeypatch, [], alpaca_fails=True)
    assert code == 1 and calls == []


def test_teardown_stops_when_flat_and_keep_never_stops(fr, monkeypatch):
    code, calls = _teardown(fr, monkeypatch, [])
    assert code == 0 and calls == [[fr.STACK, "stop"]]
    code, calls = _teardown(fr, monkeypatch, [], keep=True)
    assert calls == []


# --- durable evidence database (scripts/real-run/evidence.py) ---
@pytest.fixture
def ev():
    path = PATH.parent / "evidence.py"
    spec = importlib.util.spec_from_file_location("evidence_under_test", path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def test_db_name_throwaway_by_default(ev):
    assert ev.db_name({}, "093015") == ("desk_it_paper_093015", False)
    assert ev.db_name({"REAL_RUN_EVIDENCE": "0"}, "093015") == ("desk_it_paper_093015", False)


def test_db_name_durable_when_asked(ev):
    assert ev.db_name({"REAL_RUN_EVIDENCE": "1"}, "x") == ("desk_paper_evidence", True)
    assert ev.db_name({"REAL_RUN_DB": "desk_mine"}, "x") == ("desk_mine", True)
    assert ev.db_name({"REAL_RUN_DB": "desk_mine", "REAL_RUN_EVIDENCE": "1"}, "x") == (
        "desk_mine",
        True,
    )


@pytest.mark.parametrize(
    "bad", ["Desk", "desk-x", "x;drop", "a" * 64, "1desk", "desk_dev", "postgres"]
)
def test_db_name_refuses_unsafe_names(ev, bad):
    with pytest.raises(ValueError):
        ev.db_name({"REAL_RUN_DB": bad}, "x")


def test_db_steps_create_or_reuse_and_always_migrate(ev):
    assert ev.db_steps(durable=False, exists=False) == ["create", "migrate"]
    assert ev.db_steps(durable=True, exists=False) == ["create", "migrate"]
    assert ev.db_steps(durable=True, exists=True) == [
        "migrate",
        "token",
    ]  # deskctl's --seed is a no-op there
    with pytest.raises(ValueError):  # a throwaway name that exists is never reused
        ev.db_steps(durable=False, exists=True)
