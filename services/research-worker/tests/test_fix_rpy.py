"""Fix wave batch RPY: provider modes, credentials, node results, audit data, model checks and
usage reconciliation. Every HTTP call is mocked."""

import json
import uuid
from decimal import Decimal

import httpx
import pytest
import respx
from conftest import RUN_ID, SESSION, TENANT, make_settings, profile
from langgraph.checkpoint.memory import InMemorySaver
from psycopg_pool import ConnectionPool

from research_worker.cli import Worker, main, parser, provider_mode
from research_worker.gateway.base import Abstain, ModelRequest, ProviderError, Tariff
from research_worker.gateway.providers import ADAPTERS
from research_worker.gateway.registry import Gateway, adapter_for
from research_worker.graph.build import compiled
from research_worker.jobs import Job, JobQueue
from research_worker.models import ModelProfile, ProviderCredential, RunContext

OPENAI_URL = "https://api.openai.com/v1/responses"
GROQ_URL = "https://api.groq.com/openai/v1/chat/completions"
GROQ_ID = str(uuid.uuid5(uuid.NAMESPACE_URL, "groq"))
SECRET = "sk-session-secret-123"
OUTPUT = SESSION["fixture_provider_outputs"]["news_analyst"]


@pytest.fixture(autouse=True)
def egress(monkeypatch):
    monkeypatch.setenv("DESK_ALLOW_MODEL_EGRESS", "1")
    for name in ("OPENAI", "GROQ", "OPENROUTER", "CUSTOM"):
        monkeypatch.delenv(f"DESK_MODEL_KEY_{name}", raising=False)


@pytest.fixture
def pool(database):
    import psycopg

    with psycopg.connect(database, autocommit=True) as conn:
        conn.execute("TRUNCATE desk.research_job RESTART IDENTITY")
    with ConnectionPool(database, min_size=1, max_size=4) as p:
        yield p


def live(api, **kwargs) -> Gateway:
    return Gateway(api, make_settings(provider="profile"), **kwargs)


def session_profile(role="news_analyst", **over):
    return profile(role, **{"credential_method": "session", "secret_ref": None, **over})


def credential(
    provider="openai", endpoint="https://api.openai.com/v1", method="session", key=SECRET
):
    body = {"provider_type": provider, "endpoint": endpoint, "method": method}
    if method == "session":
        body["key"] = key
    return body


def openai_response(output=OUTPUT) -> httpx.Response:
    return httpx.Response(
        200,
        json={
            "id": "resp_1",
            "model": "rec-openai-model",
            "output": [
                {
                    "type": "message",
                    "content": [{"type": "output_text", "text": json.dumps(output)}],
                }
            ],
            "usage": {
                "input_tokens": 1000,
                "output_tokens": 100,
                "output_tokens_details": {"reasoning_tokens": 40},
            },
        },
    )


def go() -> ModelRequest:
    return ModelRequest(
        model="", messages=[{"role": "user", "content": "go"}], context_digest="sha256:x"
    )


def ctx_with(desk, p) -> RunContext:
    desk.profiles[1] = p
    return RunContext.model_validate(desk.context())


def invoke(gateway, ctx):
    return gateway.invoke_role(ctx, "news_analyst", "collect", go())


# --- SC-9 ------------------------------------------------------------------------------


def test_cli_accepts_profile_and_live_is_its_alias():
    for name in ("profile", "live"):
        assert provider_mode(parser().parse_args(["--provider", name]).provider) == "profile"
    assert provider_mode("fixture") == "fixture"


def test_profile_mode_picks_each_profiles_own_adapter(desk, api):
    fixture = profile("technical_analyst")
    real = session_profile()
    desk.profiles[1], desk.profiles[2] = real, fixture
    desk.credentials[real["provider_id"]] = credential()
    ctx = RunContext.model_validate(desk.context())
    gw = live(api)
    with respx.mock(assert_all_called=False) as router:
        route = router.post(OPENAI_URL).mock(return_value=openai_response())
        invoke(gw, ctx)
        gw.invoke_role(ctx, "technical_analyst", "collect", go())
    assert route.call_count == 1
    assert [(a["provider_type"], a["is_fixture"]) for a in desk.attempts.values()] == [
        ("openai", False),
        ("fixture", True),
    ]


# --- SC-10 / B-L5 ----------------------------------------------------------------------


def test_session_key_is_fetched_sent_and_never_logged(desk, api, caplog):
    p = session_profile()
    desk.credentials[p["provider_id"]] = credential()
    ctx = ctx_with(desk, p)
    caplog.set_level("DEBUG")
    with respx.mock() as router:
        route = router.post(OPENAI_URL).mock(return_value=openai_response())
        invoke(live(api), ctx)
    assert route.calls[0].request.headers["authorization"] == f"Bearer {SECRET}"
    assert SECRET not in caplog.text
    assert SECRET not in repr(ProviderCredential.model_validate(credential()))


def test_vault_credential_reads_the_mounted_key(desk, api, monkeypatch):
    monkeypatch.setenv("DESK_MODEL_KEY_OPENAI", "vault-key")
    p = profile("news_analyst", credential_method="vault", secret_ref="vault:openai")
    desk.credentials[p["provider_id"]] = credential(method="vault")
    ctx = ctx_with(desk, p)
    with respx.mock() as router:
        route = router.post(OPENAI_URL).mock(return_value=openai_response())
        invoke(live(api), ctx)
    assert route.calls[0].request.headers["authorization"] == "Bearer vault-key"


@pytest.mark.parametrize(
    "endpoint",
    [
        "https://evil.test/v1",
        "http://api.openai.com/v1",
        "https://api.openai.com@evil.test/v1",
        "https://api.openai.com.evil.test/v1",
        "http://10.0.0.5/v1",
    ],
)
def test_wrong_host_is_refused_before_any_request(desk, api, endpoint):
    p = session_profile()
    desk.credentials[p["provider_id"]] = credential(endpoint=endpoint)
    ctx = ctx_with(desk, p)
    with respx.mock(assert_all_called=False) as router:
        outside = router.route(host__regex=r"^(?!desk\.test$).*").mock(
            return_value=openai_response()
        )
        with pytest.raises(Abstain) as err:
            invoke(live(api), ctx)
    assert not outside.called
    assert err.value.reason_code == "PROVIDER_OUTAGE"


@pytest.mark.parametrize(
    "endpoint",
    [
        "http://localhost:9/v1",
        "http://127.0.0.1:9/v1",
        "http://[::1]:9/v1",
        "http://ollama:11434/v1",
    ],
)
def test_loopback_and_ollama_may_receive_a_key_over_http(endpoint):
    p = ModelProfile.model_validate(profile("challenger", provider="custom", endpoint=endpoint))
    cred = ProviderCredential.model_validate(credential("custom", endpoint))
    adapter = adapter_for(p, make_settings(provider="profile"), {}, cred)
    with respx.mock() as router:
        route = router.get(url__regex=r".*/models").mock(
            return_value=httpx.Response(200, json={"data": [{"id": "m"}]})
        )
        assert adapter.discover_models() == ["m"]
    assert route.called


def test_a_key_that_cannot_be_a_header_is_refused_without_echoing_it():
    p = ModelProfile.model_validate(profile("challenger"))
    cred = ProviderCredential.model_validate(credential(key="sk-a\nsk-b"))
    adapter = adapter_for(p, make_settings(provider="profile"), {}, cred)
    with respx.mock(assert_all_called=False), pytest.raises(ProviderError) as err:
        adapter.discover_models()
    assert "sk-a" not in str(err.value)


def test_no_credential_falls_back_and_records_the_reason(desk, api, monkeypatch):
    monkeypatch.setenv("DESK_MODEL_KEY_GROQ", "k2")
    p = session_profile(
        fallback_routes=[
            {
                "provider_id": GROQ_ID,
                "model_ref": "fallback-model",
                "endpoint": "https://api.groq.com/openai/v1",
                "provider_type": "groq",
            }
        ]
    )
    desk.credentials[p["provider_id"]] = (409, "NO_CREDENTIAL")
    desk.credentials[GROQ_ID] = credential("groq", "https://api.groq.com/openai/v1", "vault")
    ctx = ctx_with(desk, p)
    gw = live(api)
    reply = {
        "id": "c1",
        "model": "fallback-model",
        "choices": [{"message": {"content": json.dumps(OUTPUT)}}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5},
    }
    with respx.mock() as router:
        router.post(GROQ_URL).mock(return_value=httpx.Response(200, json=reply))
        invoke(gw, ctx)
    # the fallback needs no pinned profile of the same provider (IN-4)
    assert [a["route"] for a in desk.attempts.values()] == [f"fallback:{GROQ_ID}"]
    assert gw.route_notes(ctx.run_id, "news_analyst:collect:1") == ["primary:NO_CREDENTIAL"]


@pytest.mark.parametrize("status", [409, 403])
def test_revoked_profile_code_abstains(desk, api, status):
    desk.reserve_error["news_analyst"] = (status, "PROFILE_REVOKED")
    with pytest.raises(Abstain) as err:
        invoke(Gateway(api, make_settings()), RunContext.model_validate(desk.context()))
    assert err.value.reason_code == "PROFILE_REVOKED"


# --- CA-19 -----------------------------------------------------------------------------


def test_recorded_result_survives_a_restart_without_a_second_call(desk, api):
    p = session_profile()
    desk.credentials[p["provider_id"]] = credential()
    ctx = ctx_with(desk, p)
    with respx.mock() as router:
        route = router.post(OPENAI_URL).mock(return_value=openai_response())
        first = invoke(live(api), ctx)
        api.append_role_event(
            ctx.tenant_id, ctx.run_id, first, "collect", 1, "sha256:x", ctx.clock.session_start
        )
        before = desk.ops().count("reserve")
        again = invoke(live(api), ctx)  # a new process: nothing in memory
    assert route.call_count == 1 and again == first
    assert desk.ops().count("reserve") == before


def test_node_result_lookup_failure_never_pays(desk, api):
    desk.errors["node_result"] = (503, "UNAVAILABLE")
    with pytest.raises(Exception, match="UNAVAILABLE"):
        invoke(Gateway(api, make_settings()), RunContext.model_validate(desk.context()))
    assert desk.reservations == {} and desk.attempts == {}


def test_plan_does_not_reserve_for_recorded_roles(desk, api):
    job = Job(1, uuid.UUID(TENANT), uuid.UUID(RUN_ID), "run.start", {}, 1)
    from research_worker.cli import execute_job

    settings = make_settings()
    execute_job(compiled(InMemorySaver(), api=api, gateway=Gateway(api, settings)), job)
    reserved, attempts = desk.ops().count("reserve"), len(desk.attempts)
    desk.proposals.clear()
    # the checkpoint is lost; the server still holds every recorded result
    execute_job(compiled(InMemorySaver(), api=api, gateway=Gateway(api, settings)), job)
    assert reserved > 0
    assert desk.ops().count("reserve") == reserved
    assert len(desk.attempts) == attempts


# --- CA-21 -----------------------------------------------------------------------------


def test_failed_fan_out_reservation_abstains_before_any_call(desk, api):
    desk.reserve_error["quant_researcher"] = (409, "BUDGET_EXHAUSTED")
    start(desk, api)
    assert [a["reason_code"] for a in desk.abstentions] == ["BUDGET_EXHAUSTED"]
    assert desk.attempts == {}
    assert "event" not in desk.ops()


def start(desk, api, run_id=RUN_ID):
    from research_worker.cli import execute_job

    gateway = Gateway(api, make_settings())
    job = Job(1, uuid.UUID(TENANT), uuid.UUID(run_id), "run.start", {}, 1)
    execute_job(compiled(InMemorySaver(), api=api, gateway=gateway), job)


# --- CA-20 -----------------------------------------------------------------------------


def test_role_events_carry_audit_data(desk, api):
    start(desk, api)
    bodies = {b["role_output"]["role"]: b for b in desk.events.values()}
    ids = {b["role_output"]["role"]: desk.event_ids[k] for k, b in desk.events.items()}
    collect = ["news_analyst", "technical_analyst", "quant_researcher"]

    for body in bodies.values():
        assert body["evidence"], body["role_output"]["role"]
        assert set(body["evidence"][0]) == {"ref", "publisher", "observed_at"}
        assert "reasoning_tokens" in body
    assert [c["tool"] for c in bodies["quant_researcher"]["tool_calls"]] == [
        "score",
        "size_preview",
        "scenario",
    ]
    assert bodies["strategy_selector"]["tool_calls"] == [{"tool": "score", "result_id": "rank-1"}]
    assert bodies["news_analyst"]["tool_calls"] == []

    assert bodies["coordinator"]["parent_event_ids"] == []
    assert bodies["coordinator"]["causation_id"] is None
    assert bodies["news_analyst"]["parent_event_ids"] == [ids["coordinator"]]
    for role in ("challenger", "strategy_selector"):
        assert bodies[role]["parent_event_ids"] == [ids[r] for r in collect]
    planner = bodies["portfolio_planner"]
    assert planner["parent_event_ids"] == [ids["strategy_selector"], ids["challenger"]]
    assert planner["causation_id"] == ids["challenger"]


def test_reasoning_tokens_come_from_provider_usage(desk, api):
    p = session_profile()
    desk.credentials[p["provider_id"]] = credential()
    ctx = ctx_with(desk, p)
    gw = live(api)
    with respx.mock() as router:
        router.post(OPENAI_URL).mock(return_value=openai_response())
        invoke(gw, ctx)
    assert gw.reasoning_tokens(ctx.run_id, "news_analyst:collect:1") == 40


# --- IN-4 ------------------------------------------------------------------------------


@pytest.mark.parametrize("variant", ["full_team", "news_analyst"])
def test_proposal_terms_come_from_the_run_context(desk, api, variant):
    desk.variant = variant
    original = desk.context

    def context():
        body = original()
        body["decision_ttl_s"] = 90
        if "exit_policy" in body:
            body["exit_policy"] = {**body["exit_policy"], "time_stop_bar": 21}
        return body

    desk.context = context
    start(desk, api)
    (sent,) = desk.proposals
    assert sent["proposal"]["exit_policy"]["time_stop_bar"] == 21
    assert sent["proposal"]["expires_at"] == "2026-11-20T15:11:30Z"


def test_missing_exit_policy_is_terms_invalid(desk, api):
    original = desk.context
    desk.context = lambda: {k: v for k, v in original().items() if k != "exit_policy"}
    start(desk, api)
    assert [a["reason_code"] for a in desk.abstentions] == ["TERMS_INVALID"]
    assert desk.proposals == []


@pytest.mark.parametrize(
    ("server", "reason"),
    [("POLICY_REJECTED", "POLICY_REJECTED"), ("TERMS_MISMATCH", "TERMS_INVALID")],
)
def test_refused_proposal_uses_the_new_abstain_codes(desk, api, server, reason):
    desk.errors["proposal"] = (422, server)
    start(desk, api)
    assert [a["reason_code"] for a in desk.abstentions] == [reason]


# --- CA-18 -----------------------------------------------------------------------------


def test_ollama_defaults_to_the_compose_service():
    p = ModelProfile.model_validate(profile("challenger", provider="ollama", endpoint=None))
    with respx.mock() as router:
        route = router.get("http://ollama:11434/api/tags").mock(
            return_value=httpx.Response(200, json={"models": [{"name": "llama"}]})
        )
        adapter = ADAPTERS["ollama"].from_settings(p, make_settings(provider="profile"))
        assert adapter.discover_models() == ["llama"]
    assert route.called


# --- CA-22 / CA-23 ---------------------------------------------------------------------

CHECK = "00000000-0000-4000-8000-00000000c001"
TARIFFS = {
    ("openai", "rec-openai-model"): Tariff("t1", Decimal(2), Decimal("0.5"), Decimal(0), Decimal(8))
}


def packet_output():
    """A news analyst reply that cites the standard evidence packet."""
    body = {**OUTPUT["output"], "evidence_ids": ["E-901@1"], "contradiction_ids": []}
    return {**OUTPUT, "output": body}


def check_detail(desk, kind="profile_test", provider="openai", spend="0.08", status="queued"):
    endpoint = {
        "openai": "https://api.openai.com/v1",
        "ollama": "http://ollama:11434",
    }[provider]
    provider_id = str(uuid.uuid5(uuid.NAMESPACE_URL, provider))
    draft = None
    if kind == "profile_test":
        draft = session_profile(provider=provider, provider_id=provider_id, endpoint=endpoint)
    desk.checks[CHECK] = {
        "check_id": CHECK,
        "kind": kind,
        "status": status,
        "provider": {"id": provider_id, "type": provider, "endpoint": endpoint},
        "model": draft and draft["model_ref"],
        "profile": draft,
        "spend_limit": spend,
    }
    method = "none" if provider == "ollama" else "session"
    desk.credentials[provider_id] = credential(provider, endpoint, method)
    return provider_id


def check_worker(pool, api, **gateway_args) -> Worker:
    settings = make_settings(provider="profile")
    gateway = Gateway(api, settings, **gateway_args)
    graph = compiled(InMemorySaver(), api=api, gateway=gateway)
    return Worker(settings, api, JobQueue(pool, "w", 30), graph, gateway)


def enqueue_check(pool, payload=None):
    with pool.connection() as conn:
        conn.execute(
            "INSERT INTO desk.research_job (tenant_id, run_id, kind, dedupe_key, payload) "
            "VALUES (%s,%s,'model.check','check',%s::jsonb)",
            (TENANT, CHECK, json.dumps(payload or {"check_id": CHECK})),
        )


def job_status(pool) -> str:
    with pool.connection() as conn:
        return conn.execute("SELECT status FROM desk.research_job").fetchone()[0]


def run_check(pool, api, **gateway_args):
    enqueue_check(pool)
    assert check_worker(pool, api, **gateway_args).run_once()
    assert job_status(pool) == "done"


@pytest.mark.parametrize(
    ("provider", "url", "body"),
    [
        ("openai", "https://api.openai.com/v1/models", {"data": [{"id": "rec-openai-model"}]}),
        ("ollama", "http://ollama:11434/api/tags", {"models": [{"name": "llama"}]}),
    ],
)
def test_provider_probe_lists_models(pool, desk, api, provider, url, body):
    check_detail(desk, "provider_probe", provider)
    with respx.mock(assert_all_called=False) as router:
        route = router.get(url).mock(return_value=httpx.Response(200, json=body))
        run_check(pool, api)
    assert route.call_count == 1
    ((_, result),) = desk.check_results
    assert result["passed"] is True and result["cost_usd"] == "0"
    assert result["detail"]["model_count"] == 1
    assert result["usage_attempt_ids"] == []


@pytest.mark.parametrize(
    ("reply", "error"),
    [(httpx.Response(401), "auth"), (httpx.Response(200, json={"odd": 1}), "invalid_response")],
)
def test_provider_probe_failure_is_reported(pool, desk, api, reply, error):
    check_detail(desk, "provider_probe")
    with respx.mock(assert_all_called=False) as router:
        router.get("https://api.openai.com/v1/models").mock(return_value=reply)
        run_check(pool, api)
    ((_, result),) = desk.check_results
    assert result["passed"] is False and result["detail"]["error"] == error
    assert SECRET not in json.dumps(result)


def test_probe_without_a_credential_fails_the_check(pool, desk, api):
    provider_id = check_detail(desk, "provider_probe")
    desk.credentials[provider_id] = (409, "NO_CREDENTIAL")
    run_check(pool, api)
    ((_, result),) = desk.check_results
    assert result["passed"] is False and result["detail"]["error"] == "NO_CREDENTIAL"


def test_profile_test_makes_one_metered_call(pool, desk, api):
    check_detail(desk)
    with respx.mock(assert_all_called=False) as router:
        route = router.post(OPENAI_URL).mock(return_value=openai_response(packet_output()))
        run_check(pool, api, tariffs=TARIFFS)
    assert route.call_count == 1
    assert "untrusted-evidence" in route.calls[0].request.content.decode()
    ((_, result),) = desk.check_results
    assert result["passed"] is True, result["detail"]
    assert result["cost_usd"] == "0.0028"
    assert result["detail"]["cost_basis"] == "estimated"
    assert desk.reservations == {}  # a check belongs to no run


def test_profile_test_over_the_spend_limit_is_not_called(pool, desk, api):
    check_detail(desk, spend="0.001")
    with respx.mock(assert_all_called=False) as router:
        route = router.post(OPENAI_URL)
        run_check(pool, api, tariffs=TARIFFS)
    assert not route.called
    ((_, result),) = desk.check_results
    assert (result["passed"], result["cost_usd"]) == (False, "0")
    assert result["detail"]["error"] == "spend_limit_exceeded"


def test_profile_test_without_a_price_is_not_called(pool, desk, api):
    check_detail(desk)
    with respx.mock(assert_all_called=False) as router:
        route = router.post(OPENAI_URL)
        run_check(pool, api, tariffs={})
    assert not route.called
    ((_, result),) = desk.check_results
    assert result["detail"]["error"] == "no_price_for_route"


def test_profile_test_timeout_is_charged_the_upper_bound(pool, desk, api):
    check_detail(desk)
    with respx.mock(assert_all_called=False) as router:
        router.post(OPENAI_URL).mock(side_effect=httpx.ReadTimeout("slow"))
        run_check(pool, api, tariffs=TARIFFS)
    ((_, result),) = desk.check_results
    assert result["passed"] is False
    assert result["detail"]["cost_basis"] == "upper_bound"
    assert Decimal(result["cost_usd"]) > 0


def test_profile_test_rejects_unusable_output(pool, desk, api):
    check_detail(desk)
    with respx.mock(assert_all_called=False) as router:
        router.post(OPENAI_URL).mock(return_value=openai_response({"summary": "no"}))
        run_check(pool, api, tariffs=TARIFFS)
    ((_, result),) = desk.check_results
    assert result["passed"] is False and result["detail"]["error"] == "invalid_output"
    assert result["cost_usd"] == "0.0028"


def test_retried_profile_test_never_pays_twice(pool, desk, api):
    check_detail(desk)
    desk.errors["check_result"] = (503, "UNAVAILABLE")
    enqueue_check(pool)
    with respx.mock(assert_all_called=False) as router:
        route = router.post(OPENAI_URL).mock(return_value=openai_response())
        worker = check_worker(pool, api, tariffs=TARIFFS)
        worker.run_once()
        assert job_status(pool) == "pending"
        del desk.errors["check_result"]
        with pool.connection() as conn:
            conn.execute("UPDATE desk.research_job SET next_attempt_at = now()")
        worker.run_once()
    assert route.call_count == 1
    assert job_status(pool) == "done"
    assert desk.check_results[-1][1]["detail"]["error"] == "interrupted"
    assert Decimal(desk.check_results[-1][1]["cost_usd"]) > 0


def test_changed_draft_fails_and_finished_check_is_skipped(pool, desk, api):
    desk.checks[CHECK] = (409, "CONFLICT")
    run_check(pool, api)
    assert desk.check_results[-1][1]["detail"]["error"] == "draft_changed"
    with pool.connection() as conn:
        conn.execute("TRUNCATE desk.research_job")
    desk.check_results.clear()
    check_detail(desk, "provider_probe", status="passed")
    run_check(pool, api)
    assert desk.check_results == []


# --- CA-27 -----------------------------------------------------------------------------


def pending(desk, provider="fixture", request_id=None, run_id=RUN_ID):
    attempt = str(uuid.uuid4())
    desk.pending.append(
        {
            "attempt_id": attempt,
            "run_id": run_id,
            "provider_type": provider,
            "provider_request_id": request_id,
            "reserved_usd": "0.06",
        }
    )
    return attempt


def test_reconciles_on_startup_and_every_ten_minutes(pool, desk, api):
    enqueue_check(pool)  # the queue names the tenants
    now = [1000.0]
    worker = check_worker(pool, api, clock=lambda: now[0])
    first = pending(desk)
    worker.reconcile_if_due()
    assert desk.reconciles == [
        (first, {"finality": "final", "cost_usd": "0.06", "provider_request_id": None})
    ]
    second = pending(desk)
    now[0] += 599
    worker.reconcile_if_due()
    assert len(desk.reconciles) == 1
    now[0] += 1
    worker.reconcile_if_due()
    assert desk.reconciles[-1][0] == second


def test_openrouter_is_reconciled_by_request_id_and_unknown_stays_pending(
    pool, desk, api, monkeypatch
):
    monkeypatch.setenv("DESK_MODEL_KEY_OPENROUTER", "or-key")
    provider_id = str(uuid.uuid5(uuid.NAMESPACE_URL, "openrouter"))
    endpoint = "https://openrouter.ai/api/v1"
    desk.profiles[0] = profile(
        "coordinator",
        provider="openrouter",
        provider_id=provider_id,
        endpoint=endpoint,
        credential_method="vault",
        secret_ref="vault:or",
    )
    known = pending(desk, "openrouter", "gen-1")
    pending(desk, "openrouter", "gen-missing")
    pending(desk, "openrouter", None)
    pending(desk, "openai", "resp_1")
    enqueue_check(pool)
    with respx.mock(assert_all_called=False) as router:
        router.get(f"{endpoint}/generation", params={"id": "gen-1"}).mock(
            return_value=httpx.Response(200, json={"data": {"id": "gen-1", "total_cost": 0.0012}})
        )
        router.get(f"{endpoint}/generation", params={"id": "gen-missing"}).mock(
            return_value=httpx.Response(404)
        )
        check_worker(pool, api).reconcile_if_due()
    assert desk.reconciles == [
        (known, {"finality": "final", "cost_usd": "0.0012", "provider_request_id": "gen-1"})
    ]
    assert len(desk.pending) == 3


def test_reconcile_failure_does_not_stop_the_worker(pool, desk, api):
    enqueue_check(pool)
    desk.errors["pending"] = (503, "UNAVAILABLE")
    check_worker(pool, api).reconcile_if_due()


def test_fixture_mode_worker_never_verifies_a_real_provider(pool, desk, api):
    check_detail(desk, "provider_probe")
    enqueue_check(pool)
    settings = make_settings()
    gateway = Gateway(api, settings)
    graph = compiled(InMemorySaver(), api=api, gateway=gateway)
    assert Worker(settings, api, JobQueue(pool, "w", 30), graph, gateway).run_once()
    ((_, result),) = desk.check_results
    assert result["passed"] is False and result["detail"]["error"] == "fixture_worker"


@pytest.mark.parametrize("name", ["profile", "live"])
def test_cli_starts_with_the_compose_provider(pool, database, desk, monkeypatch, tmp_path, name):
    token = tmp_path / "token"
    token.write_text("test-token")
    monkeypatch.setenv("DESK_API_URL", "http://desk.test")
    monkeypatch.setenv("DESK_SERVICE_TOKEN_FILE", str(token))
    monkeypatch.setenv("DESK_RESEARCH_DSN", database)
    assert main(["--provider", name, "--once"]) == 0
    assert desk.heartbeats[-1]["provider"] == "profile"
