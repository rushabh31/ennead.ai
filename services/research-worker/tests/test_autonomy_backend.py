"""ApiBackend against a fake internal API: it submits only Rust's own terms, never patched ones."""

import uuid
from datetime import UTC, datetime
from decimal import Decimal
from typing import Any

import pytest
from conftest import FakeDesk, evidence_items, make_settings

from research_worker.autonomy.backend import ApiBackend, PlanRefused
from research_worker.autonomy.plan import Envelope, TradePlan
from research_worker.gateway.registry import Gateway
from research_worker.models import (
    EvidenceItem,
    Proposal,
    ProposalOutcome,
    Ranking,
    RunContext,
    SizingResult,
)

PAIR = "SYN:KITE|event-continuation@3"
RANKING = {
    "ranking_id": "rank-1",
    "scorer_version": "scorer@1",
    "pairs": [
        {
            "instrument_id": "SYN:KITE",
            "strategy_version": "event-continuation@3",
            "score_bp": "18.00",
            "state": "Eligible",
            "rejection_code": None,
            "lower_bound": None,
            "es95": None,
            "ev_net": None,
        },
        {
            "instrument_id": "SYN:ORLN",
            "strategy_version": "range-breakout@2",
            "score_bp": "6.00",
            "state": "Eligible",
            "rejection_code": None,
            "lower_bound": None,
            "es95": None,
            "ev_net": None,
        },
    ],
    "selected": {
        "instrument_id": "SYN:KITE",
        "strategy_version": "event-continuation@3",
        "score_bp": "18.00",
    },
    "runner_up": {
        "instrument_id": "SYN:ORLN",
        "strategy_version": "range-breakout@2",
        "score_bp": "6.00",
    },
    "strongest_rejection": None,
}
SIZING = {
    "sizing_id": "size-1",
    "quantity": 40,
    "limit_price": "50.05",
    "stop_trigger": "49.50",
    "fee_reserve": "1.00",
    "cash_reservation": "2003.00",
    "planned_loss_at_stop": "24.80",
    "stress_exit_price": "48.90",
    "stress_loss": "46.60",
    "expected_model_cost": "0.84",
    "binding": "cash",
    "components": {"cash_max": 40, "loss_max": 40},
    "gate_message": None,
}


class FakeApi:
    """Records what the backend sends; returns canned Rust results."""

    def __init__(self) -> None:
        self.submitted: list[tuple[Proposal, str, str]] = []

    def get_snapshot_evidence(self, tenant_id, snapshot_id, ids=None):
        return [EvidenceItem.model_validate(i) for i in evidence_items()]

    def get_snapshot_features(self, tenant_id, snapshot_id, instrument_id):
        raise AssertionError("not used")

    def score_run(self, tenant_id, run_id):
        return Ranking.model_validate(RANKING)

    def size_preview(self, tenant_id, run_id, instrument_id, strategy_version):
        return SizingResult.model_validate(SIZING)

    def evaluate_scenario(self, *args):
        return {"scenario_id": "scen-1"}

    def get_run_context(self, tenant_id, run_id):
        raise AssertionError("context already carries the exit policy")

    def submit_proposal(self, tenant_id, run_id, proposal, sizing_id, ranking_id):
        self.submitted.append((proposal, sizing_id, ranking_id))
        return ProposalOutcome.model_validate(
            {
                "decision_id": str(uuid.uuid4()),
                "proposal_digest": "sha256:" + "b" * 64,
                "authority": "approval_required",
                "status": "pending_approval",
                "expires_at": datetime(2026, 11, 20, 15, 11, tzinfo=UTC),
                "run_status": "Review ready",
            }
        )


def make_ctx(**over: Any) -> RunContext:
    desk = FakeDesk()
    desk.calls.append(("score", "", {}))  # the context only reports the policy once scored
    return RunContext.model_validate({**desk.context(), **over})


def backend(api: FakeApi | None = None, **ctx_over: Any) -> tuple[ApiBackend, FakeApi]:
    api = api or FakeApi()
    gateway = Gateway(api, make_settings())  # type: ignore[arg-type]
    return ApiBackend(api, gateway, make_ctx(**ctx_over)), api  # type: ignore[arg-type]


def envelope(**over: Any) -> Envelope:
    refs = ["E-14@1"]
    base: dict[str, Any] = {
        "ranking_id": "rank-1",
        "ranking": RANKING,
        "eligible": {PAIR: Decimal("18.00")},
        "top": PAIR,
        "sized": {PAIR: SIZING},
        "evidence": {r: {"instrument_id": "SYN:KITE", "category": "issuer_release"} for r in refs},
        "current_bar": 9,
    }
    return Envelope.model_validate({**base, **over})


def plan(**over: Any) -> TradePlan:
    body: dict[str, Any] = {
        "instrument_id": "SYN:KITE",
        "strategy_version": "event-continuation@3",
        "thesis": "Confirmed earnings beat with strong continuation.",
        "entry_limit": "50.05",
        "quantity": 40,
        "stop": "49.50",
        "targets": [{"price": "50.75", "quantity": 25}],
        "trailing_exit": "50.60",
        "time_stop_bar": 23,
        "invalidation": ["closes below the stop"],
        "evidence_refs": ["E-14@1"],
        "reason": "top ranked and sized",
    }
    return TradePlan.model_validate({**body, **over})


def test_exact_top_plan_submits_rust_terms_unchanged():
    be, api = backend()
    out = be.submit_plan(plan(), envelope())
    assert out["authority"] == "approval_required"
    ((proposal, sizing_id, ranking_id),) = api.submitted
    assert (sizing_id, ranking_id) == ("size-1", "rank-1")
    assert proposal.quantity == SIZING["quantity"]
    assert proposal.limit_price == Decimal(SIZING["limit_price"])
    assert proposal.stop_trigger == Decimal(SIZING["stop_trigger"])
    assert proposal.cash_reservation == Decimal(SIZING["cash_reservation"])
    assert proposal.planned_loss == Decimal(SIZING["planned_loss_at_stop"])
    assert proposal.fee_reserve == Decimal(SIZING["fee_reserve"])
    assert proposal.stress_loss == Decimal(SIZING["stress_loss"])
    assert proposal.stress_exit_price == Decimal(SIZING["stress_exit_price"])
    assert proposal.expected_model_cost == Decimal(SIZING["expected_model_cost"])
    assert proposal.runner_up is not None
    assert proposal.runner_up.instrument_id == RANKING["runner_up"]["instrument_id"]
    assert proposal.runner_up.strategy_version == RANKING["runner_up"]["strategy_version"]
    assert (proposal.instrument_id, proposal.strategy_version) == (
        "SYN:KITE",
        "event-continuation@3",
    )
    assert proposal.evidence_refs == ["E-14@1"]
    assert proposal.exit_policy == make_ctx().exit_policy


@pytest.mark.parametrize(
    ("over", "needle"),
    [
        ({"quantity": 30, "targets": [{"price": "50.75", "quantity": 20}]}, "quantity 30"),
        ({"entry_limit": "50.00"}, "entry limit 50.00"),
        ({"stop": "49.60", "trailing_exit": "50.60"}, "stop 49.60"),
        ({"targets": [{"price": "51.00", "quantity": 25}]}, "exit terms"),
        ({"time_stop_bar": 20}, "exit terms"),
        ({"instrument_id": "SYN:ORLN", "strategy_version": "range-breakout@2"}, "not the top"),
        ({"evidence_refs": ["E-99@1"]}, "never read"),
    ],
)
def test_any_deviation_is_refused_and_nothing_is_sent(over, needle):
    be, api = backend()
    env = envelope(sized={PAIR: SIZING, "SYN:ORLN|range-breakout@2": SIZING})
    with pytest.raises(PlanRefused) as e:
        be.submit_plan(plan(**over), env)
    assert needle in str(e.value)
    assert "Until the server can re-size" in str(e.value)
    assert api.submitted == []


def test_rust_selecting_nothing_is_refused():
    be, api = backend()
    ranking = {**RANKING, "selected": None}
    with pytest.raises(PlanRefused, match="selected no pair"):
        be.submit_plan(plan(), envelope(ranking=ranking, top=None))
    assert api.submitted == []


def test_unsized_pair_is_refused():
    be, api = backend()
    with pytest.raises(PlanRefused, match="size_preview"):
        be.submit_plan(plan(), envelope(sized={}))
    assert api.submitted == []


def test_fresh_backend_submits_from_the_envelope_alone():
    env = envelope()
    be, api = backend()  # never scored or sized in this process, as after a resume
    assert be.submit_plan(plan(), env)["decision_id"]
    assert len(api.submitted) == 1


def test_position_is_normalised():
    pos = {"episode_id": "ep-1", "held_qty": "25", "state": "open", "entry_basis": "50.05"}
    api = FakeApi()
    fresh = make_ctx(position=pos)
    api.get_run_context = lambda tenant_id, run_id: fresh  # type: ignore[method-assign]
    got = backend(api)[0].position()  # read fresh: the run context at start has no position
    assert got is not None
    assert got["quantity"] == 25
    assert got["episode_id"] == "ep-1"
    api.get_run_context = lambda tenant_id, run_id: make_ctx()  # type: ignore[method-assign]
    assert backend(api)[0].position() is None


def _ctx_policy(**over: Any) -> dict[str, Any]:
    ctx_policy = make_ctx().exit_policy
    assert ctx_policy is not None
    return {**ctx_policy.model_dump(mode="json"), **over}


def test_exit_policy_is_checked_against_the_server_context_not_the_fixture():
    # the context's policy (what is submitted) differs from the fixture file's
    be, api = backend(exit_policy=_ctx_policy(time_stop_bar=20))
    assert be.submit_plan(plan(time_stop_bar=20), envelope())["decision_id"]
    ((proposal, _, _),) = api.submitted
    assert proposal.exit_policy.time_stop_bar == 20


def test_plan_matching_only_the_fixture_policy_is_refused():
    be, api = backend(exit_policy=_ctx_policy(time_stop_bar=20))
    with pytest.raises(PlanRefused, match="exit terms"):
        be.submit_plan(plan(time_stop_bar=23), envelope())
    assert api.submitted == []


def test_fixture_policy_is_the_fallback_when_context_has_none():
    be, _ = backend()
    be.ctx = be.ctx.model_copy(update={"exit_policy": None})
    be._check_terms(plan(), envelope(), SizingResult.model_validate(SIZING))


def test_current_bar_comes_from_the_run_clock():
    be, _ = backend()
    assert be.current_bar() == 9


T2_TARGETS = [{"price": "50.75", "quantity": 25}, {"price": "51.10", "quantity": 15}]


def test_two_target_plan_matches_a_final_target_policy():
    be, api = backend(exit_policy=_ctx_policy(final_target={"trigger_close_gte": "51.10"}))
    assert be.submit_plan(plan(targets=T2_TARGETS), envelope())["decision_id"]
    ((proposal, _, _),) = api.submitted
    assert proposal.exit_policy.final_target is not None
    assert proposal.exit_policy.final_target.trigger_close_gte == Decimal("51.10")


def test_refusal_names_the_final_target_when_the_policy_has_one():
    be, api = backend(exit_policy=_ctx_policy(final_target={"trigger_close_gte": "51.10"}))
    with pytest.raises(PlanRefused, match="final target 51.10"):
        be.submit_plan(plan(), envelope())
    assert api.submitted == []


def test_refusal_omits_the_final_target_when_the_policy_has_none():
    be, _ = backend()
    with pytest.raises(PlanRefused) as e:
        be.submit_plan(plan(targets=T2_TARGETS), envelope())
    assert "exit terms" in str(e.value)
    assert "final target" not in str(e.value)
