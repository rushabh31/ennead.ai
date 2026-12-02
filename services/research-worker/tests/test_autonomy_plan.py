"""plan.py invariants, tested directly (no graph)."""

from decimal import Decimal
from typing import Any

import pytest
from pydantic import ValidationError

from research_worker.autonomy.plan import PLAN_SCHEMA, Envelope, TradePlan, check_revision
from research_worker.models import (
    RankedPair,
    Ranking,
    SelectedPair,
    SizingComponents,
    SizingResult,
)

KITE, EC = "SYN:KITE", "event-continuation@3"


def plan(**over: Any) -> TradePlan:
    body: dict[str, Any] = {
        "instrument_id": KITE,
        "strategy_version": EC,
        "thesis": "t",
        "entry_limit": "50.00",
        "quantity": 40,
        "stop": "49.50",
        "targets": [{"price": "52.00", "quantity": 20}],
        "trailing_exit": "50.50",
        "time_stop_bar": 10,
        "invalidation": ["x"],
        "evidence_refs": ["E-1@1"],
        "reason": "r",
    }
    body.update(over)
    return TradePlan.model_validate(body)


def pair(i: str, s: str, score: str | None, state: str, rej: str | None = None) -> RankedPair:
    return RankedPair(
        instrument_id=i,
        strategy_version=s,
        score_bp=score,
        state=state,
        rejection_code=rej,
        lower_bound=None,
        es95=None,
        ev_net=None,
    )


def sizing() -> SizingResult:
    return SizingResult(
        sizing_id="size-1",
        quantity=40,
        limit_price=Decimal("50.05"),
        stop_trigger=Decimal("49.50"),
        fee_reserve=Decimal("1.00"),
        cash_reservation=Decimal("2003.00"),
        planned_loss_at_stop=Decimal("25.00"),
        stress_exit_price=Decimal("48.90"),
        stress_loss=Decimal("46.60"),
        expected_model_cost=Decimal("0.84"),
        binding="exposure",
        components=SizingComponents(),
        gate_message=None,
    )


def env(evidence: list[dict[str, Any]] | None = None) -> Envelope:
    e = Envelope()
    e.record_ranking(
        Ranking(
            ranking_id="r1",
            scorer_version="s@1",
            pairs=[pair(KITE, EC, "18", "Eligible")],
            selected=SelectedPair(instrument_id=KITE, strategy_version=EC, score_bp="18"),
            runner_up=None,
            strongest_rejection=None,
        )
    )
    e.record_sizing(KITE, EC, sizing())
    e.record_evidence(
        evidence
        if evidence is not None
        else [{"ref": "E-1@1", "instrument_id": KITE, "category": "issuer_release"}]
    )
    return e


def test_valid_plan_fits() -> None:
    assert env().check_entry(plan()) == []


def test_revision_cannot_lower_trailing_exit() -> None:
    errs = check_revision(plan(), plan(trailing_exit="50.25"), 40)
    assert any("lower the trailing exit" in e for e in errs)


def test_revision_cannot_drop_trailing_exit() -> None:
    new = plan().model_copy(update={"trailing_exit": None})
    assert any("drop the trailing exit" in e for e in check_revision(plan(), new, 40))


def test_revision_trailing_must_exceed_stop() -> None:
    old = plan(trailing_exit=None)
    errs = check_revision(old, plan(trailing_exit="49.50"), 40)
    assert any("above the stop" in e for e in errs)


def test_revision_tightening_is_allowed() -> None:
    assert check_revision(plan(), plan(trailing_exit="51.00", stop="49.60"), 40) == []


def test_revision_fails_closed_without_position() -> None:
    assert any("No open position" in e for e in check_revision(plan(), plan(), 0))


def test_revision_targets_checked_against_held() -> None:
    assert any("exceed" in e for e in check_revision(plan(), plan(), 10))


def test_revision_ignores_version() -> None:
    assert check_revision(plan(), plan(version=9), 40) == []


@pytest.mark.parametrize(
    "item",
    [
        {"ref": "E-1@1", "instrument_id": "SYN:ORLN", "category": "issuer_release"},
        {
            "ref": "E-1@1",
            "instrument_id": KITE,
            "category": "issuer_release",
            "syndicated_of": "E-0@1",
        },
        {"ref": "E-1@1", "instrument_id": KITE, "category": "commentary"},
    ],
)
def test_entry_needs_own_issuer_release(item: dict[str, Any]) -> None:
    errs = env([item]).check_entry(plan())
    assert any("issuer release" in e for e in errs)


@pytest.mark.parametrize(
    "other",
    [
        {"ref": "E-2@1", "instrument_id": KITE, "category": "commentary"},
        {
            "ref": "E-2@1",
            "instrument_id": KITE,
            "category": "syndication",
            "syndicated_of": "release-v1",
        },
        {"ref": "E-2@1", "instrument_id": "SYN:OTHER", "category": "issuer_release"},
    ],
)
def test_entry_rejects_any_cited_ref_that_is_not_an_issuer_release(other: dict[str, Any]) -> None:
    """The desk refuses a proposal unless EVERY cited ref is a confirmed issuer release about
    the instrument (422, the run ends TERMS_INVALID): the model is told here, by ref, so that it
    can drop the copy or the commentary and propose again."""
    e = env([{"ref": "E-1@1", "instrument_id": KITE, "category": "issuer_release"}, other])
    errs = e.check_entry(plan(evidence_refs=["E-1@1", "E-2@1"]))
    assert len(errs) == 1 and "E-2@1" in errs[0] and "E-1@1" not in errs[0]
    assert "issuer release" in errs[0]
    # without the other ref the plan fits
    assert e.check_entry(plan(evidence_refs=["E-1@1"])) == []


def test_entry_accepts_several_issuer_releases() -> None:
    e = env(
        [
            {"ref": "E-1@1", "instrument_id": KITE, "category": "issuer_release"},
            {"ref": "E-2@1", "instrument_id": KITE, "category": "issuer_release"},
        ]
    )
    assert e.check_entry(plan(evidence_refs=["E-2@1", "E-1@1"])) == []


def test_entry_unread_evidence_rejected() -> None:
    errs = env().check_entry(plan(evidence_refs=["E-1@1", "E-9@1"]))
    assert any("never read" in e for e in errs)


def test_at_most_two_targets() -> None:
    three = [
        {"price": "52.00", "quantity": 10},
        {"price": "53.00", "quantity": 10},
        {"price": "54.00", "quantity": 20},
    ]
    with pytest.raises(ValidationError):
        plan(targets=three)
    assert PLAN_SCHEMA["properties"]["targets"]["maxItems"] == 2
    assert PLAN_SCHEMA["properties"]["targets"]["minItems"] == 1


@pytest.mark.parametrize("field", ["entry_limit", "stop", "trailing_exit"])
def test_three_decimal_price_rejected(field: str) -> None:
    with pytest.raises(ValidationError):
        plan(**{field: "50.005"})


def test_three_decimal_target_rejected() -> None:
    with pytest.raises(ValidationError):
        plan(targets=[{"price": "52.001", "quantity": 20}])


def test_set_clock_and_past_time_limit() -> None:
    e = env()
    assert e.check_entry(plan(time_stop_bar=10)) == []
    e.set_clock(10)
    assert any("past" in x for x in e.check_entry(plan(time_stop_bar=10)))


def test_top_comes_from_ranking_selected_on_tie() -> None:
    a, b = "SYN:AAA", "SYN:BBB"
    e = Envelope()
    e.record_ranking(
        Ranking(
            ranking_id="r2",
            scorer_version="s@1",
            pairs=[pair(b, "s@1", "10", "Eligible"), pair(a, "s@1", "10", "Eligible")],
            selected=SelectedPair(instrument_id=a, strategy_version="s@1", score_bp="10"),
            runner_up=None,
            strongest_rejection=None,
        )
    )
    assert e.top == f"{a}|s@1"
    assert set(e.eligible) == {f"{a}|s@1", f"{b}|s@1"}


def test_eligible_uses_state_not_rejection_code() -> None:
    e = Envelope()
    e.record_ranking(
        Ranking(
            ranking_id="r3",
            scorer_version="s@1",
            pairs=[pair(KITE, EC, "18", "Eligible"), pair("SYN:ORLN", "rb@2", "5", "Skipped")],
            selected=None,
            runner_up=None,
            strongest_rejection=None,
        )
    )
    assert list(e.eligible) == [f"{KITE}|{EC}"]
    assert e.top is None


def test_rescoring_clears_sizes_from_the_old_ranking() -> None:
    e = env()
    assert e.sized
    e.record_ranking(
        Ranking(
            ranking_id="r2",
            scorer_version="s@1",
            pairs=[pair(KITE, EC, "18", "Eligible")],
            selected=SelectedPair(instrument_id=KITE, strategy_version=EC, score_bp="18"),
            runner_up=None,
            strongest_rejection=None,
        )
    )
    assert e.sized == {}


def test_revision_targets_cannot_exceed_the_new_quantity() -> None:
    errs = check_revision(
        plan(), plan(quantity=20, targets=[{"price": "50.75", "quantity": 25}]), 40
    )
    assert any("target" in e.lower() for e in errs)


def test_unreadable_held_quantity_fails_closed() -> None:
    assert check_revision(plan(), plan(), "10.5")  # type: ignore[arg-type]


# ---- Target 2 (final target) -------------------------------------------------------------

EC5 = "event-continuation@5"
TWO = [{"price": "50.75", "quantity": 25}, {"price": "51.10", "quantity": 15}]


def test_two_targets_parse_when_t2_sells_the_remainder() -> None:
    p = plan(strategy_version=EC5, targets=TWO)
    assert [t.price for t in p.targets] == [Decimal("50.75"), Decimal("51.10")]


@pytest.mark.parametrize("t2", ["50.75", "50.70"])
def test_t2_must_be_above_t1(t2: str) -> None:
    with pytest.raises(ValidationError, match="above the first"):
        plan(targets=[TWO[0], {"price": t2, "quantity": 15}])


@pytest.mark.parametrize("q2", [10, 20])
def test_t2_quantity_is_exactly_the_remainder(q2: int) -> None:
    with pytest.raises(ValidationError, match="remainder"):
        plan(targets=[TWO[0], {"price": "51.10", "quantity": q2}])


def test_t2_needs_shares_left_after_the_scale_out() -> None:
    # 40 shares, scale-out 40: nothing remains for T2
    with pytest.raises(ValidationError):
        plan(targets=[{"price": "50.75", "quantity": 40}, {"price": "51.10", "quantity": 1}])


def test_three_decimal_t2_rejected() -> None:
    with pytest.raises(ValidationError):
        plan(targets=[TWO[0], {"price": "51.105", "quantity": 15}])


def test_exit_policy_maps_t2_to_final_target() -> None:
    ep = plan(strategy_version=EC5, targets=TWO).exit_policy()
    assert ep.final_target is not None
    assert ep.final_target.trigger_close_gte == Decimal("51.10")
    assert ep.scale_out.trigger_close_gte == Decimal("50.75")
    assert ep.scale_out.quantity == 25
    body = ep.model_dump(mode="json", by_alias=True)
    assert body["final_target"] == {"trigger_close_gte": "51.10"}


def test_exit_policy_without_t2_has_no_final_target_key() -> None:
    # the @3 single-target plan serialises exactly as before, so its digest matches Rust
    ep = plan().exit_policy()
    assert ep.final_target is None
    assert "final_target" not in ep.model_dump(mode="json", by_alias=True)


def test_two_target_plan_fits_the_envelope() -> None:
    assert env().check_entry(plan(targets=TWO)) == []


def test_revision_cannot_add_t2() -> None:
    old = plan(targets=[TWO[0]])
    errs = check_revision(old, plan(targets=TWO), 40)
    assert any("final target" in e for e in errs)


def test_revision_cannot_remove_t2() -> None:
    errs = check_revision(plan(targets=TWO), plan(targets=[TWO[0]]), 40)
    assert any("final target" in e for e in errs)


@pytest.mark.parametrize("t2", ["51.40", "50.90"])
def test_revision_may_move_t2_up_or_down(t2: str) -> None:
    new = plan(targets=[TWO[0], {"price": t2, "quantity": 15}])
    assert check_revision(plan(targets=TWO), new, 40) == []


def test_revision_with_t2_checks_the_scale_out_against_held() -> None:
    # T2 sells only what remains, so a partly filled entry (30 of 40) still allows a revision
    assert check_revision(plan(targets=TWO), plan(targets=TWO), 30) == []
    assert any("held" in e for e in check_revision(plan(targets=TWO), plan(targets=TWO), 20))


def test_plan_schema_allows_two_targets_with_string_prices() -> None:
    t = PLAN_SCHEMA["properties"]["targets"]
    assert t["items"]["properties"]["price"]["type"] == "string"
