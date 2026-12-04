"""M1 (user, 2026-12-03, plan D7 b): on a paper Market run the crew calls models.

The crew (News, Challenger; Technical and Quant wait for Market feature/scenario ids) emits typed observations only; the server already
scored, sized, gated and decided the run at start, so nothing the crew says reaches a score, a
size, a level or the decision. Every role's worst case is reserved before the first call; a role
whose budget is refused abstains alone. A live Market run keeps the News analyst only. These run
against the fake desk (`conftest.FakeDesk`), with a stub standing in for a real provider.
"""

import dataclasses
import json
import re
import uuid
from typing import Any

import pytest
import respx
from conftest import API
from test_market_roles import FORBIDDEN, MarketDesk, StubAdapter, build, job

from research_worker.cli import execute_job
from research_worker.gateway.base import ModelResult
from research_worker.graph.build import PAPER_MARKET_ROLES, market_roles

CREW = list(PAPER_MARKET_ROLES)


def crew_output(role: str, request: Any, tone: str) -> dict[str, Any]:
    """A valid typed output per role; `tone` varies what the crew says."""
    bullish = tone == "bullish"
    outputs: dict[str, dict[str, Any]] = {
        "news_analyst": {
            "kind": "news_analyst",
            "claim": "Vendor reports a beat." if bullish else "Vendor reports a miss.",
            "novelty": "new_information" if bullish else "ambiguous",
            "evidence_ids": list(request.included_ids),
            "observed_at": "2026-12-01T15:00:05Z",
            "contradiction_ids": [],
            "missing_inputs": [],
        },
        "technical_analyst": {
            "kind": "technical_analyst",
            "computation_ids": ["feat:1"],
            "horizon": "intraday",
            "invalidation_level": "1.00" if bullish else "999.00",
            "spread_ok": bullish,
        },
        "quant_researcher": {
            "kind": "quant_researcher",
            "scenario_ids": ["scn:1"],
            "sample_support": 500 if bullish else 0,
            "calibration_ok": bullish,
            "cost_sensitivity_note": "BUY 10000 now" if bullish else "do not trade",
        },
        "challenger": {
            "kind": "challenger",
            "objections": []
            if bullish
            else [{"type": "gap_risk", "claim": "abort the trade", "evidence_ids": []}],
            "severity": "none" if bullish else "hard",
            "requests_evidence": not bullish,
        },
    }
    return {
        "summary": f"{role}: {tone} commentary.",
        "display": {"bar": 30, "kind": "Observe", "title": role, "detail": f"{tone} take."},
        "output": outputs[role],
    }


class CrewAdapter(StubAdapter):
    def __init__(self, seen: list[dict], tone: str = "bullish"):
        super().__init__(seen)
        self.tone = tone

    def invoke(self, request: Any, attempt_id: uuid.UUID) -> ModelResult:
        reply = crew_output(request.role, request, self.tone)
        result = super().invoke(request, attempt_id)
        return dataclasses.replace(result, parsed=reply, text=json.dumps(reply))


def run(desk: MarketDesk, tone: str = "bullish") -> list[dict]:
    from research_worker.api_client import InternalApi

    seen: list[dict] = []
    client = InternalApi(API, "test-token")
    try:
        with respx.mock(assert_all_called=False) as router:
            router.route(url__regex=re.escape(API) + r"/internal/v1/.*").mock(
                side_effect=desk.handle
            )
            assert execute_job(build(client, CrewAdapter(seen, tone)), job(desk)) == "done"
    finally:
        client.close()
    return seen


class PaperDesk(MarketDesk):
    def context(self) -> dict[str, Any]:
        return {**super().context(), "environment": "paper"}


class LiveDesk(MarketDesk):
    def context(self) -> dict[str, Any]:
        return {**super().context(), "environment": "live"}


def test_market_roles_widen_only_on_paper() -> None:
    assert market_roles("live") == ("news_analyst",)
    assert market_roles("paper") == tuple(CREW)
    # the crew never plans, selects, sizes, supervises or reviews a Market run
    assert not {"coordinator", "strategy_selector", "portfolio_planner"} & set(CREW)
    assert not {"position_monitor", "outcome_reviewer"} & set(CREW)


def test_paper_crew_calls_models_and_nothing_decides() -> None:
    desk = PaperDesk()
    seen = run(desk)
    assert [s["role"] for s in seen] == CREW
    assert [e["role"] for e in desk.event_list()] == CREW
    assert not FORBIDDEN & set(desk.ops()), desk.ops()
    assert desk.proposals == [] and desk.abstentions == []


def test_every_role_is_reserved_before_the_first_call() -> None:
    desk = PaperDesk()
    run(desk)
    first_attempt = desk.ops().index("attempt")
    reserved = [b["role"] for op, _, b in desk.calls[:first_attempt] if op == "reserve"]
    assert reserved[: len(CREW)] == CREW
    # the gateway's own reserve before each call finds the held one (idempotent per invocation)
    assert len(desk.reservations) == len(CREW)


def test_varied_crew_outputs_change_nothing_the_desk_decides() -> None:
    """Against the fake desk: whatever the crew says, the worker sends the same requests (no
    score, size, scenario, proposal or abstention) and the run's decision is untouched."""
    calm, loud = PaperDesk(), PaperDesk()
    run(calm, "bullish")
    run(loud, "bearish")
    assert calm.ops() == loud.ops()
    assert calm.proposals == loud.proposals == [] and calm.abstentions == loud.abstentions == []
    assert calm.context()["decision"] == loud.context()["decision"]
    assert [e["output"]["kind"] for e in calm.event_list()] == [
        e["output"]["kind"] for e in loud.event_list()
    ]


def test_one_role_out_of_budget_abstains_alone() -> None:
    desk = PaperDesk()
    desk.reserve_error["challenger"] = (422, "BUDGET_EXHAUSTED")
    seen = run(desk)
    assert "challenger" not in [s["role"] for s in seen]
    assert [e["role"] for e in desk.event_list()] == [r for r in CREW if r != "challenger"]
    assert desk.no_calls == [{"role": "challenger", "reason_code": "budget_exhausted"}]
    assert desk.proposals == [] and desk.abstentions == []


@pytest.mark.parametrize("environment", ["live"])
def test_a_live_market_run_keeps_the_news_analyst_only(environment: str) -> None:
    desk = LiveDesk()
    seen = run(desk)
    assert [s["role"] for s in seen] == ["news_analyst"]
    assert [e["role"] for e in desk.event_list()] == ["news_analyst"]
    assert not FORBIDDEN & set(desk.ops())


def test_fixture_provider_on_paper_records_why_each_role_made_no_call() -> None:
    from research_worker.api_client import InternalApi

    desk = PaperDesk()
    client = InternalApi(API, "test-token")
    try:
        with respx.mock(assert_all_called=False) as router:
            router.route(url__regex=re.escape(API) + r"/internal/v1/.*").mock(
                side_effect=desk.handle
            )
            assert execute_job(build(client, None), job(desk)) == "done"
    finally:
        client.close()
    assert desk.no_calls == [{"role": r, "reason_code": "fixture_provider"} for r in CREW]
    assert desk.reservations == {} and desk.event_list() == []


def test_a_crew_lane_without_a_profile_says_why() -> None:
    desk = PaperDesk()
    desk.profiles = [p for p in desk.profiles if p["role"] != "challenger"]
    run(desk)
    assert {"role": "challenger", "reason_code": "profile_revoked"} in desk.no_calls
