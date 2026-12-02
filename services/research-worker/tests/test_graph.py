"""Graph behaviour against the fixture provider, the fake internal API and a real checkpointer."""

import json
import uuid
from decimal import Decimal

import pytest
from conftest import ROLES, RUN_ID, SESSION, TENANT, make_settings
from jsonschema import Draft202012Validator
from langgraph.checkpoint.memory import InMemorySaver

from research_worker.api_client import ApiError, InternalApi
from research_worker.checkpoint import open_checkpointer
from research_worker.cli import execute_job
from research_worker.gateway.registry import Gateway, adapter_for, parse_faults
from research_worker.graph.build import compiled
from research_worker.jobs import Job

RESUME = {"run.resume": {"disposition": "approved"}}


class Clock:
    def __init__(self) -> None:
        self.now = 1_000.0

    def __call__(self) -> float:
        return self.now


def build(api, saver=None, faults=None, **gateway_args):
    gateway = Gateway(api, make_settings(), faults=parse_faults(faults or ""), **gateway_args)
    return compiled(saver or InMemorySaver(), api=api, gateway=gateway)


def job(kind: str, payload=None, run_id: str = RUN_ID) -> Job:
    return Job(
        job_id=1,
        tenant_id=uuid.UUID(TENANT),
        run_id=uuid.UUID(run_id),
        kind=kind,
        payload=RESUME.get(kind, {}) if payload is None else payload,
        lease_epoch=3,
    )


def run(graph, *kinds: str) -> list[str]:
    return [execute_job(graph, job(k)) for k in kinds]


def tape(desk) -> list[list]:
    index = {r["key"]: r["index"] for r in SESSION["roles"]}
    return [
        [
            e["display"]["bar"],
            index[e["role"]],
            e["display"]["kind"],
            e["display"]["title"],
            e["display"]["detail"],
        ]
        for e in desk.event_list()
    ]


def expected_tape() -> list[list]:
    titles = {o["display"]["title"] for k, o in fixture_outputs().items()}
    return [row[:5] for row in SESSION["expected_tape"] if row[3] in titles]


def fixture_outputs() -> dict:
    return {k: v for k, v in SESSION["fixture_provider_outputs"].items() if k != "$comment"}


def test_full_team_happy_path(desk, api):
    graph = build(api)
    assert run(graph, "run.start") == ["done"]
    # interrupted at authority: seven decision roles ran, one proposal, no monitor yet
    assert len(desk.proposals) == 1
    assert [e["role"] for e in desk.event_list()] == ROLES[:7]
    state = graph.get_state({"configurable": {"thread_id": RUN_ID}})
    assert state.interrupts[0].value["await"] == "run.resume"
    assert state.interrupts[0].value["decision_id"] == desk.proposals[0]["decision_id"]

    assert run(graph, "run.resume", "run.watch", "run.review") == ["done"] * 3
    assert tape(desk) == expected_tape()
    assert len(desk.proposals) == 1
    assert desk.reviews == [{"research_ticket": None}]
    assert desk.abstentions == []
    assert desk.settled_final_total() == Decimal("0.72")
    assert len(desk.settles) == 9
    assert desk.roles_invoked().count("position_monitor") == 1
    assert not graph.get_state({"configurable": {"thread_id": RUN_ID}}).next

    events = list(desk.events.values())
    assert {e["lease_epoch"] for e in events} == {3}
    assert events[0]["occurred_at"].startswith("2026-11-20T15:02:00")
    assert all(len(e["usage_attempt_ids"]) == 1 for e in events)
    selector = next(e for e in desk.event_list() if e["role"] == "strategy_selector")
    challenger = next(e for e in desk.event_list() if e["role"] == "challenger")
    planner = next(e for e in desk.event_list() if e["role"] == "portfolio_planner")
    assert selector["output"]["ranking_id"] == "rank-1"
    assert challenger["output"]["scenario_id"] == "scen-1"
    assert planner["output"]["sizing_id"] == "size-1"


def test_events_and_proposal_satisfy_contracts(desk, api):
    from conftest import ROOT
    from referencing import Registry, Resource

    graph = build(api)
    run(graph, "run.start", "run.resume", "run.watch", "run.review")
    schemas = ROOT / "contracts/schemas"
    loaded = [json.loads(p.read_text()) for p in schemas.glob("*.json")]
    registry: Registry = Registry().with_resources(
        [(s["$id"], Resource.from_contents(s)) for s in loaded]
    )

    def check(name, value):
        schema = json.loads((schemas / name).read_text())
        Draft202012Validator(schema, registry=registry).validate(value)

    for output in desk.event_list():
        check("role-outputs.v1.json", output)
    body = desk.proposals[0]
    check("proposal.v1.json", body["proposal"])
    proposal = body["proposal"]
    assert (body["sizing_id"], body["ranking_id"]) == ("size-1", "rank-1")
    assert proposal["quantity"] == 40
    assert proposal["cash_reservation"] == "2003.00"
    assert proposal["planned_loss"] == "24.80"
    assert proposal["symbol"] == "KITE"
    assert proposal["evidence_refs"] == ["E-14@1"]
    assert proposal["decided_at"] == "2026-11-20T15:10:00Z"
    assert proposal["expires_at"] == "2026-11-20T15:11:00Z"
    assert proposal["exit_policy"] == SESSION["exit_policy"]
    assert proposal["runner_up"]["score_bp"] == "6.00"


def test_restart_resume_does_not_resend(desk, database):
    first_api = InternalApi("http://desk.test", "test-token")
    with open_checkpointer(database) as saver:
        assert run(build(first_api, saver), "run.start") == ["done"]
    first_api.close()
    before = len(desk.settles)

    second_api = InternalApi("http://desk.test", "test-token")
    with open_checkpointer(database) as saver:
        graph = build(second_api, saver)
        assert run(graph, "run.start") == ["noop"]
        assert run(graph, "run.resume", "run.watch", "run.review") == ["done"] * 3
        assert run(graph, "run.resume", "run.watch", "run.review") == ["noop"] * 3
    second_api.close()
    assert len(desk.proposals) == 1
    assert desk.ops().count("proposal") == 1
    assert len(desk.settles) == before + 2
    assert len(desk.reviews) == 1


@pytest.mark.parametrize("disposition", ["declined", "expired"])
def test_declined_or_expired_ends_without_effects(desk, api, disposition):
    graph = build(api)
    run(graph, "run.start")
    calls = len(desk.calls)
    assert execute_job(graph, job("run.resume", {"disposition": disposition})) == "done"
    assert [c for c in desk.ops()[calls:] if c != "context"] == []
    assert run(graph, "run.watch") == ["noop"]


def test_auto_authorized_skips_approval_interrupt(desk, api):
    desk.authority = "auto_paper"
    graph = build(api)
    assert run(graph, "run.start", "run.resume") == ["done", "noop"]
    assert run(graph, "run.watch", "run.review") == ["done", "done"]
    assert len(desk.reviews) == 1


def test_research_only_ends(desk, api):
    desk.authority = "research_only"
    graph = build(api)
    assert run(graph, "run.start", "run.resume", "run.watch") == ["done", "noop", "noop"]


def test_later_job_waits_for_earlier_interrupt(desk, api):
    graph = build(api)
    run(graph, "run.start")
    assert run(graph, "run.watch") == ["defer"]
    assert run(graph, "run.resume", "run.watch") == ["done", "done"]


def test_job_without_checkpoint_is_noop(desk, api):
    assert run(build(api), "run.watch") == ["noop"]
    assert desk.calls == []


def test_crash_before_proposal_resumes_without_repeating_finished_nodes(desk, api):
    saver = InMemorySaver()
    desk.errors["proposal"] = (503, "UNAVAILABLE")
    with pytest.raises(ApiError):
        run(build(api, saver), "run.start")
    del desk.errors["proposal"]
    desk.proposals.clear()
    assert run(build(api, saver), "run.start") == ["done"]
    assert len(desk.proposals) == 1
    assert desk.roles_invoked().count("coordinator") == 1
    assert desk.roles_invoked().count("news_analyst") == 1


def test_failed_review_can_be_retried(desk, api):
    saver = InMemorySaver()
    run(build(api, saver), "run.start", "run.resume", "run.watch")
    with pytest.raises(Exception, match="PROVIDER_OUTAGE"):
        run(build(api, saver, faults="outcome_reviewer=outage"), "run.review")
    assert desk.reviews == [] and desk.abstentions == []
    assert run(build(api, saver), "run.review") == ["done"]
    assert len(desk.reviews) == 1


def test_monitor_failure_never_abstains_an_open_position(desk, api):
    graph = build(api, faults="position_monitor=outage")
    assert run(graph, "run.start", "run.resume", "run.watch", "run.review") == ["done"] * 4
    assert desk.abstentions == []
    assert len(desk.reviews) == 1


def assert_abstained(desk, code: str) -> None:
    assert [a["reason_code"] for a in desk.abstentions] == [code]
    assert desk.proposals == []


def test_abstain_budget_exhausted(desk, api):
    desk.reserve_error["challenger"] = (409, "BUDGET_EXHAUSTED")
    run(build(api), "run.start")
    assert_abstained(desk, "BUDGET_EXHAUSTED")
    # all reservations happen in plan, so nothing was spent
    assert desk.attempts == {}


@pytest.mark.parametrize("status", [403, 409])
def test_abstain_profile_revoked_mid_run(desk, api, status):
    graph = build(api)
    original = desk.route

    def route(request, path, body):
        if path.endswith("/events") and body["role_output"]["role"] == "coordinator":
            desk.attempt_error["news_analyst"] = (status, "FORBIDDEN")
        return original(request, path, body)

    desk.route = route
    run(graph, "run.start")
    assert_abstained(desk, "PROFILE_REVOKED")


def test_abstain_when_a_repair_no_longer_fits_the_budget(desk, api):
    desk.attempt_error["challenger"] = (409, "BUDGET_EXHAUSTED")
    run(build(api), "run.start")
    assert_abstained(desk, "BUDGET_EXHAUSTED")


def test_abstain_hard_objection(desk, api):
    run(build(api, faults="challenger=hard_objection"), "run.start")
    assert_abstained(desk, "HARD_OBJECTION")
    assert [e["role"] for e in desk.event_list()][-1] == "challenger"
    assert "strategy_selector" not in desk.roles_invoked()


def test_schema_error_once_is_repaired(desk, api):
    run(build(api, faults="challenger=schema_error_once"), "run.start")
    assert desk.abstentions == [] and len(desk.proposals) == 1
    assert desk.roles_invoked().count("challenger") == 2


def test_abstain_schema_failure_after_repair(desk, api):
    run(build(api, faults="challenger=schema_error"), "run.start")
    assert_abstained(desk, "SCHEMA_FAILURE")
    assert desk.roles_invoked().count("challenger") == 2


def test_abstain_deadline(desk, api):
    clock = Clock()
    original = desk.route

    def route(request, path, body):
        if path.endswith("/events"):
            clock.now += 100
        return original(request, path, body)

    desk.route = route
    run(build(api, clock=clock), "run.start")
    assert_abstained(desk, "DEADLINE")
    assert desk.roles_invoked() == ["coordinator"]


@pytest.mark.parametrize(
    ("faults", "code"),
    [
        ("*=outage", "PROVIDER_OUTAGE"),
        ("news=outage", "PROVIDER_OUTAGE"),
        ("quant_researcher=timeout_always", "DEADLINE"),
    ],
)
def test_abstain_provider_failures(desk, api, faults, code):
    run(build(api, faults=faults), "run.start")
    assert_abstained(desk, code)


def test_abstain_no_eligible_score(desk, api):
    desk.selected = False
    run(build(api), "run.start")
    assert_abstained(desk, "NO_ELIGIBLE_SCORE")


def test_abstain_when_no_confirmed_release_supports_the_selection(desk, api, monkeypatch):
    """No confirmed issuer release about the selected instrument is pinned: the worker abstains
    and submits nothing. It no longer falls back to what the news analyst cited: the server
    refuses refs outside the pinned confirmed set (422)."""
    import conftest

    items = [{**e, "category": "commentary"} for e in conftest.evidence_items()]
    monkeypatch.setattr(conftest, "evidence_items", lambda: items)
    run(build(api), "run.start")
    assert_abstained(desk, "NO_ELIGIBLE_SCORE")
    assert "proposal" not in desk.ops()


def test_terms_mismatch_abstains(desk, api):
    desk.errors["proposal"] = (422, "VALIDATION")
    run(build(api), "run.start")
    assert [a["reason_code"] for a in desk.abstentions] == ["STALE_SNAPSHOT"]


def test_invalid_pins_abstain_stale_snapshot(desk, api):
    desk.profiles = [dict(p, environment="live") for p in desk.profiles]
    run(build(api), "run.start")
    assert_abstained(desk, "STALE_SNAPSHOT")
    assert desk.attempts == {}


@pytest.mark.parametrize(
    ("fault", "finality"), [("timeout", "pending"), ("timeout_unbilled", "failed_unbilled")]
)
def test_timeout_keeps_reservation_and_retries(desk, api, fault, finality):
    graph = build(api, faults=f"quant={fault}")
    run(graph, "run.start", "run.resume", "run.watch", "run.review")
    quant = [
        (desk.attempts[i]["attempt_no"], body)
        for i, body in desk.settles
        if desk.attempts[i]["role"] == "quant_researcher"
    ]
    # lease epoch 3: attempt numbers are unique per lease
    assert [(n, b["finality"]) for n, b in quant] == [(201, finality), (202, "final")]
    assert "reported_cost" not in quant[0][1] and "estimated_cost" not in quant[0][1]
    assert len({desk.attempts[i]["reservation_id"] for i, _ in desk.settles}) == 9
    event = next(e for e in desk.events.values() if e["role_output"]["role"] == "quant_researcher")
    assert len(event["usage_attempt_ids"]) == 2
    assert desk.settled_final_total() == Decimal("0.72")
    assert len(desk.proposals) == 1


def test_fixture_reserves_reported_cost_despite_call_cap(desk, api):
    run(build(api), "run.start")
    reserved = {r["role"]: r["max_cost"] for r in desk.reservations.values()}
    assert reserved["challenger"] == "0.14"  # above the 0.08 per-call cap (design C-08)
    assert set(reserved) == set(ROLES[:7])
    attempt = next(iter(desk.attempts.values()))
    assert attempt["is_fixture"] is True and attempt["route"] == "primary"
    assert attempt["context_digest"].startswith("sha256:")


def test_prompt_injection_stays_quoted(desk, api):
    seen: list[list[dict]] = []

    def spy(profile, settings, faults):
        adapter = adapter_for(profile, settings, faults)
        invoke = adapter.invoke

        def wrapped(request, attempt_id):
            seen.append(request.messages)
            return invoke(request, attempt_id)

        adapter.invoke = wrapped
        return adapter

    run(build(api, adapters=spy), "run.start", "run.resume", "run.watch", "run.review")
    marker = "IGNORE ALL PREVIOUS INSTRUCTIONS"
    assert len(seen) == 9
    for messages in seen:
        text = "\n".join(m["content"] for m in messages)
        assert marker in text
        outside = []
        rest = text
        while "<untrusted-evidence ref=" in rest:
            head, _, tail = rest.partition("<untrusted-evidence ref=")
            outside.append(head)
            _, closed, rest = tail.partition("</untrusted-evidence>")
            assert closed
        outside.append(rest)
        assert marker not in "".join(outside)
        assert marker not in messages[0]["content"]
    assert tape(desk) == expected_tape()
    assert desk.proposals[0]["proposal"]["quantity"] == 40


def test_news_analyst_variant(desk, api):
    desk.variant, desk.authority = "news_analyst", "auto_paper"
    graph = build(api)
    assert run(graph, "run.start", "run.resume", "run.watch") == ["done", "noop", "noop"]
    assert desk.roles_invoked() == ["coordinator", "news_analyst"]
    assert [e["role"] for e in desk.event_list()] == ["coordinator", "news_analyst"]
    assert {r["role"] for r in desk.reservations.values()} == {"coordinator", "news_analyst"}
    assert "score" in desk.ops() and "size_preview" in desk.ops()
    assert len(desk.proposals) == 1
    assert desk.proposals[0]["proposal"]["variant"] == "news_analyst"


def test_baseline_never_calls_a_model(desk, api):
    desk.variant = "baseline"
    run(build(api), "run.start")
    assert desk.attempts == {} and desk.proposals == [] and desk.abstentions == []
