"""Shared fixtures: a respx-mocked internal API and a throwaway Postgres database."""

import json
import os
import re
import uuid
from decimal import Decimal
from pathlib import Path
from typing import Any

import httpx
import psycopg
import pytest
import respx

from research_worker.api_client import InternalApi
from research_worker.config import Settings

ROOT = Path(__file__).resolve().parents[3]
FIXTURES = ROOT / "fixtures"
SESSION = json.loads((FIXTURES / "earnings-session" / "session.json").read_text("utf-8"))

TENANT = "00000000-0000-4000-8000-000000000001"
ACCOUNT = "00000000-0000-4000-8000-000000000002"
MANDATE = "00000000-0000-4000-8000-000000000010"
RUN_ID = "00000000-0000-4000-8000-000000001042"
ROLES = [r["key"] for r in SESSION["roles"]]
DIGEST = "sha256:" + "a" * 64
API = "http://desk.test"


def profile(role: str, **over: Any) -> dict[str, Any]:
    base: dict[str, Any] = {
        "role": role,
        "environment": "paper",
        "profile_id": f"paper.{role}",
        "revision": 1,
        "provider": "openai",
        "provider_id": str(uuid.uuid5(uuid.NAMESPACE_URL, "openai")),
        "credential_method": "fixture",
        "endpoint": "https://api.openai.com/v1",
        "model_ref": "rec-openai-model",
        "reasoning": {"kind": "effort", "value": "default"},
        "limits": {
            "max_output_tokens": 1800,
            "timeout_ms": 15000,
            "max_attempts": 2,
            "context_tokens": 8192,
        },
        "budget": {"currency": "USD", "max_call": "0.08", "max_day": "3.00"},
        "tools": [],
        "prompt_ref": f"{role}@1",
        "prompt_body": f"You are the {role}. Return a cited structured result.",
        "secret_ref": "fixture",
        "fallback_routes": [],
        "harness": {"research_rounds": 2, "retry_limit": 1, "memory_scope": "Run and mandate"},
    }
    base.update(over)
    return base


def evidence_items() -> list[dict[str, Any]]:
    cutoff = SESSION["expected_snapshot_at_cutoff"]["evidence_refs"]
    items = []
    for e in SESSION["evidence"]:
        ref = f"{e['evidence_id']}@{e['revision']}"
        if ref not in cutoff:
            continue
        category = (
            "commentary"
            if e["payload"].get("category") == "commentary"
            else "syndication"
            if e["syndicated_of"]
            else "issuer_release"
        )
        item = {k: v for k, v in e.items() if k != "fingerprint"}
        items.append({**item, "ref": ref, "category": category, "trusted": False})
    return items


class FakeDesk:
    """In-memory stand-in for /internal/v1 with the idempotency rules the worker relies on."""

    def __init__(self, variant: str = "full_team", authority: str = "review"):
        self.variant = variant
        self.authority = authority
        self.profiles = [profile(r) for r in ROLES]
        self.calls: list[tuple[str, str, dict[str, Any]]] = []
        self.events: dict[str, dict[str, Any]] = {}
        self.reservations: dict[str, dict[str, Any]] = {}
        self.attempts: dict[str, dict[str, Any]] = {}
        self.settles: list[tuple[str, dict[str, Any]]] = []
        self.proposals: list[dict[str, Any]] = []
        self.abstentions: list[dict[str, Any]] = []
        self.reviews: list[dict[str, Any]] = []
        self.heartbeats: list[dict[str, Any]] = []
        self.errors: dict[str, tuple[int, str] | tuple[int, str, str]] = {}
        self.reserve_error: dict[str, tuple[int, str]] = {}
        self.attempt_error: dict[str, tuple[int, str]] = {}
        self.selected = True
        self.node_results: dict[str, dict[str, Any]] = {}
        self.event_ids: dict[str, str] = {}
        # provider_id -> ProviderCredential body, or an (status, code) refusal
        self.credentials: dict[str, Any] = {}
        self.pending: list[dict[str, Any]] = []
        self.reconciles: list[tuple[str, dict[str, Any]]] = []
        self.checks: dict[str, Any] = {}
        self.check_results: list[tuple[str, dict[str, Any]]] = []

    # helpers for assertions
    def ops(self) -> list[str]:
        return [c[0] for c in self.calls]

    def event_list(self) -> list[dict[str, Any]]:
        return [e["role_output"] for e in self.events.values()]

    def roles_invoked(self) -> list[str]:
        return [a["role"] for a in self.attempts.values()]

    def context(self) -> dict[str, Any]:
        required = {"full_team": ROLES, "news_analyst": ROLES[:2], "baseline": []}[self.variant]
        decision = None
        if self.proposals:
            decision = {
                "decision_id": self.proposals[0]["decision_id"],
                "status": "pending_approval",
                "proposal_digest": DIGEST,
                "expires_at": "2026-11-20T15:11:00Z",
            }
        return {
            "run_id": RUN_ID,
            "display_id": "R-1042",
            "tenant_id": TENANT,
            "account_id": ACCOUNT,
            "environment": "paper",
            "variant": self.variant,
            "fixture": "earnings-session",
            "seed": 42,
            "graph_revision": "desk-graph@1",
            "required_roles": required,
            "mandate": {
                "mandate_id": MANDATE,
                "revision": 1,
                "name": "Event-driven equities",
                "authority": self.authority,
                "policy_digest": DIGEST,
                "capital": "2050.00",
                "planned_loss": "25.00",
                "stress_limit": "55.00",
                "daily_model_budget": "3.00",
                "strategy_version_ids": ["event-continuation@3"],
                "max_spread_bp": "15",
                "per_run_model_cap": "1.00",
                "per_call_model_cap": "0.08",
            },
            "snapshot": {
                "snapshot_id": SESSION["expected_snapshot_at_cutoff"]["snapshot_id"],
                "session_id": SESSION["session_id"],
                "as_of": SESSION["decision_cutoff"]
                if isinstance(SESSION["decision_cutoff"], str)
                else "2026-11-20T15:10:00Z",
                "digest": DIGEST,
                "evidence_refs": SESSION["expected_snapshot_at_cutoff"]["evidence_refs"],
                "security_master_rev": "sm@1",
                "calendar_rev": "cal@1",
                "feature_versions": ["features@1"],
                "strategy_versions": [{"id": "event-continuation@3", "digest": DIGEST}],
            },
            "profiles": self.profiles,
            "budgets": {
                k: "0"
                for k in [
                    "run_limit",
                    "run_settled",
                    "run_reserved",
                    "day_limit",
                    "day_settled",
                    "day_reserved",
                ]
            },
            "clock": {"session_start": SESSION["session_start"], "bar": 9, "clock_kind": "sim"},
            "decision": decision,
            "position": None,
            "decision_ttl_s": SESSION["decision"]["expires_after_seconds"],
            # like the server: only once a pair has been scored and selected
            **(
                {"exit_policy": SESSION["exit_policy"]}
                if self.selected and "score" in self.ops()
                else {}
            ),
        }

    def handle(self, request: httpx.Request) -> httpx.Response:
        path = request.url.path.removeprefix("/internal/v1")
        body = json.loads(request.content) if request.content else {}
        assert request.headers["authorization"] == "Bearer test-token"
        op, resp = self.route(request, path, body)
        self.calls.append((op, path, body))
        if op != "heartbeat":
            assert request.headers["x-desk-tenant"] == TENANT
        if op in self.errors:
            return self.error(*self.errors[op])
        return resp()

    @staticmethod
    def error(status: int, code: str, message: str | None = None) -> httpx.Response:
        return httpx.Response(
            status,
            json={
                "code": code,
                "message": code.lower() if message is None else message,
                "correlation_id": str(uuid.uuid4()),
                "retry_class": "none",
            },
        )

    def route(self, request: httpx.Request, path: str, body: dict[str, Any]):
        ok = lambda data, status=200: lambda: httpx.Response(status, json=data)
        if "/node-results/" in path:
            key = path.split("/node-results/")[1]
            found = self.node_results.get(key)
            return "node_result", (ok(found) if found else lambda: self.error(404, "NOT_FOUND"))
        if path.endswith("/credential"):
            provider_id = path.split("/")[2]
            found = self.credentials.get(provider_id) or self.default_credential(provider_id)
            if isinstance(found, tuple):
                return "credential", lambda: self.error(*found)
            return "credential", ok(found)
        if path.endswith("/usage/attempts") and request.method == "GET":
            assert request.url.params["finality"] == "pending"
            return "pending", ok({"items": list(self.pending)})
        if path.endswith("/reconcile"):
            attempt_id = path.split("/")[3]

            def reconcile() -> httpx.Response:
                self.reconciles.append((attempt_id, body))
                self.pending = [p for p in self.pending if p["attempt_id"] != attempt_id]
                return httpx.Response(
                    200,
                    json={
                        "attempt_id": attempt_id,
                        "finality": body["finality"],
                        "cost": body["cost_usd"],
                    },
                )

            return "reconcile", reconcile
        if path.startswith("/model-checks/"):
            check_id = path.split("/")[2]
            if path.endswith("/result"):

                def result() -> httpx.Response:
                    self.check_results.append((check_id, body))
                    status = "passed" if body["passed"] else "failed"
                    return httpx.Response(200, json={"check_id": check_id, "status": status})

                return "check_result", result
            found = self.checks.get(check_id, (404, "NOT_FOUND"))
            if isinstance(found, tuple):
                return "check_detail", lambda: self.error(*found)
            return "check_detail", ok(found)
        if path.endswith("/context"):
            return "context", ok(self.context())
        if path.endswith("/evidence"):
            snapshot = path.split("/")[2]
            return "evidence", ok({"snapshot_id": snapshot, "items": evidence_items()})
        if path.endswith("/features"):
            values = [
                {
                    "computation_id": f"features:SYN:KITE:{n}",
                    "name": n,
                    "value": v,
                    "unit": u,
                }
                for n, v, u in [("spread_bp", "8.00", "bp"), ("dollar_volume", "1332000", "USD")]
            ]
            return "features", ok(
                {
                    "snapshot_id": path.split("/")[2],
                    "instrument_id": request.url.params["instrument_id"],
                    "feature_version": "features@1",
                    "window_end": "2026-11-20T15:10:00Z",
                    "lookback_bars": 10,
                    "warmup_ok": True,
                    "quality_flags": [],
                    "values": values,
                }
            )
        if path.endswith("/score"):
            selected = {
                "instrument_id": "SYN:KITE",
                "strategy_version": "event-continuation@3",
                "score_bp": "18.00",
            }
            return "score", ok(
                {
                    "ranking_id": "rank-1",
                    "scorer_version": "scorer@1",
                    "pairs": [],
                    "selected": selected if self.selected else None,
                    "runner_up": {
                        "instrument_id": "SYN:ORLN",
                        "strategy_version": "range-breakout@2",
                        "score_bp": "6.00",
                    },
                    "strongest_rejection": None,
                }
            )
        if path.endswith("/size-preview"):
            return "size_preview", ok(
                {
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
            )
        if path.endswith("/scenarios/evaluate"):
            return "scenario", ok(
                {
                    "scenario_id": "scen-1",
                    "stress_loss": "46.60",
                    "within_limit": True,
                    "stress_limit": "55.00",
                }
            )
        if path.endswith("/events"):
            key = body["role_output"]["logical_invocation"]

            def append() -> httpx.Response:
                replayed = key in self.events
                self.events.setdefault(key, body)
                seq = list(self.events).index(key) + 1
                event_id = self.event_ids.setdefault(key, str(uuid.uuid4()))
                self.node_results.setdefault(
                    key,
                    {
                        "node_id": body["node_id"],
                        "logical_invocation": key,
                        "attempt": body["attempt"],
                        "status": "accepted",
                        "result_ref": {"event_id": event_id, "role_output": body["role_output"]},
                        "actual_cost_usd": None,
                    },
                )
                return httpx.Response(
                    200, json={"seq": seq, "event_id": event_id, "replayed": replayed}
                )

            return "event", append
        if path.endswith("/usage/reservations"):
            key = body["logical_invocation"]

            def reserve() -> httpx.Response:
                if body["role"] in self.reserve_error:
                    return self.error(*self.reserve_error[body["role"]])
                found = self.reservations.setdefault(
                    key, {**body, "reservation_id": str(uuid.uuid4())}
                )
                return httpx.Response(
                    200, json={"reservation_id": found["reservation_id"], "state": "held"}
                )

            return "reserve", reserve
        if path.endswith("/usage/attempts"):

            def start() -> httpx.Response:
                if body["role"] in self.attempt_error:
                    return self.error(*self.attempt_error[body["role"]])
                # like storage::usage: the same (invocation, attempt_no) returns the same id
                key = (body["logical_invocation"], body["attempt_no"])
                for attempt_id, a in self.attempts.items():
                    if (a["logical_invocation"], a["attempt_no"]) == key:
                        return httpx.Response(201, json={"attempt_id": attempt_id})
                attempt_id = str(uuid.uuid4())
                self.attempts[attempt_id] = body
                return httpx.Response(201, json={"attempt_id": attempt_id})

            return "attempt", start
        if path.endswith("/settle"):
            attempt_id = path.split("/")[3]

            def settle() -> httpx.Response:
                assert attempt_id in self.attempts
                self.settles.append((attempt_id, body))
                return httpx.Response(
                    200,
                    json={
                        "attempt_id": attempt_id,
                        "finality": body["finality"],
                        "cost": body.get("reported_cost"),
                    },
                )

            return "settle", settle
        if path.endswith("/proposals"):

            def propose() -> httpx.Response:
                decision_id = str(uuid.uuid4())
                self.proposals.append({**body, "decision_id": decision_id})
                authority, status, run_status = {
                    "review": ("approval_required", "pending_approval", "Review ready"),
                    "auto_paper": ("mandate_authorized", "auto_authorized", "Accepted"),
                    "research_only": ("research_only", "rejected", "Abstained"),
                }[self.authority]
                return httpx.Response(
                    201,
                    json={
                        "decision_id": decision_id,
                        "proposal_digest": DIGEST,
                        "authority": authority,
                        "status": status,
                        "expires_at": "2026-11-20T15:11:00Z",
                        "run_status": run_status,
                        "gate_message": None,
                    },
                )

            return "proposal", propose
        if path.endswith("/abstain"):

            def abstain() -> httpx.Response:
                self.abstentions.append(body)
                return httpx.Response(200, json={"run_status": "Abstained"})

            return "abstain", abstain
        if path.endswith("/review"):

            def review() -> httpx.Response:
                self.reviews.append(body)
                return httpx.Response(200, json={"revision": 2, "status": "final"})

            return "review", review
        if path.endswith("/heartbeat"):

            def beat() -> httpx.Response:
                self.heartbeats.append(body)
                return httpx.Response(204)

            return "heartbeat", beat
        raise AssertionError(f"unexpected path {path}")

    def default_credential(self, provider_id: str) -> Any:
        """The connection of the pinned profile that uses this provider."""
        # a connection has one method: prefer the profile that names a real one
        for p in sorted(self.profiles, key=lambda p: p.get("credential_method") == "fixture"):
            if p["provider_id"] == provider_id:
                method = p.get("credential_method") or "vault"
                return {"provider_type": p["provider"], "endpoint": p["endpoint"], "method": method}
        return (404, "NOT_FOUND")

    def settled_final_total(self) -> Decimal:
        return sum(
            (Decimal(b["reported_cost"]) for _, b in self.settles if b["finality"] == "final"),
            Decimal(0),
        )


@pytest.fixture
def desk():
    fake = FakeDesk()
    with respx.mock(assert_all_called=False) as router:
        router.route(url__regex=re.escape(API) + r"/internal/v1/.*").mock(side_effect=fake.handle)
        yield fake


@pytest.fixture
def api():
    client = InternalApi(API, "test-token")
    yield client
    client.close()


def make_settings(**over: Any) -> Settings:
    values: dict[str, Any] = {
        "api_url": API,
        "service_token": "test-token",
        "db_dsn": "postgres://localhost/postgres",
        "provider": "fixture",
        "worker_id": "test-worker",
        "fixtures_dir": FIXTURES,
    }
    values.update(over)
    return Settings(**values)


@pytest.fixture
def settings() -> Settings:
    return make_settings()


@pytest.fixture(scope="session")
def database():
    name = f"desk_research_test_{os.getpid()}"
    admin = "postgres://localhost:5432/postgres"
    with psycopg.connect(admin, autocommit=True) as conn:
        conn.execute(f'DROP DATABASE IF EXISTS "{name}" WITH (FORCE)')
        conn.execute(f'CREATE DATABASE "{name}"')
    dsn = f"postgres://localhost:5432/{name}"
    migration = (ROOT / "db/migrations/0003_market_research.sql").read_text("utf-8")
    table = re.search(r"CREATE TABLE desk\.research_job \(.*?\n\);", migration, re.DOTALL)
    assert table
    # 0008 widens the job kinds (model.check)
    fix = (ROOT / "db/migrations/0008_fix_wave.sql").read_text("utf-8")
    widen = re.findall(r"ALTER TABLE desk\.research_job[^;]*?(?:kind)[^;]*;", fix)
    assert widen
    with psycopg.connect(dsn, autocommit=True) as conn:
        conn.execute("CREATE SCHEMA desk")
        conn.execute("CREATE SCHEMA research")
        conn.execute(table.group(0))
        for statement in widen:
            conn.execute(statement)
    yield dsn
    with psycopg.connect(admin, autocommit=True) as conn:
        conn.execute(f'DROP DATABASE IF EXISTS "{name}" WITH (FORCE)')
