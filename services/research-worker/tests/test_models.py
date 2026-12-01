"""Pydantic models and JSON Schemas accept the same contract data and the models round-trip it."""

import copy
import hashlib
import json
from decimal import Decimal
from pathlib import Path

import pytest
from jsonschema import Draft202012Validator
from pydantic import ValidationError
from referencing import Registry, Resource

from research_worker import models

ROOT = Path(__file__).resolve().parents[3]
SCHEMAS = ROOT / "contracts" / "schemas"
RUN_ID = "00000000-0000-4000-8000-000000001042"


def load(path: Path):
    return json.loads(path.read_text(encoding="utf-8"))


REGISTRY: Registry = Registry().with_resources(
    [(s["$id"], Resource.from_contents(s)) for s in map(load, SCHEMAS.glob("*.json"))]
)


def check_schema(name: str, instance) -> None:
    Draft202012Validator(load(SCHEMAS / name), registry=REGISTRY).validate(instance)


SESSION = load(ROOT / "fixtures" / "earnings-session" / "session.json")
OUTPUTS = {k: v for k, v in SESSION["fixture_provider_outputs"].items() if not k.startswith("$")}
NUMERIC = load(ROOT / "contracts" / "test-vectors" / "numeric.json")
PROPOSAL = NUMERIC["canonical_digest"]["proposal_case"]["input"]


def role_output(role: str) -> dict:
    entry = OUTPUTS[role]
    return {
        "schema_version": 1,
        "role": role,
        "run_id": RUN_ID,
        "logical_invocation": f"{role}:node:1",
        "summary": entry["summary"],
        "display": entry["display"],
        "output": entry["output"],
    }


def dump(model) -> dict:
    return model.model_dump(mode="json", by_alias=True)


def test_all_nine_roles_present():
    assert sorted(OUTPUTS) == sorted(r["key"] for r in SESSION["roles"])


@pytest.mark.parametrize("role", sorted(OUTPUTS))
def test_fixture_role_output(role):
    data = role_output(role)
    check_schema("role-outputs.v1.json", data)
    out = models.RoleOutput.model_validate(data)
    assert out.output.kind == role
    dumped = dump(out)
    check_schema("role-outputs.v1.json", dumped)
    expected = copy.deepcopy(data)
    expected["display"].setdefault("tape", True)
    assert dumped == expected


@pytest.mark.parametrize("role", sorted(OUTPUTS))
def test_role_output_rejects_extra_fields(role):
    data = role_output(role)
    data["output"] = {**data["output"], "surprise": 1}
    with pytest.raises(ValidationError):
        models.RoleOutput.model_validate(data)


def test_proposal_case_round_trip_and_digest():
    check_schema("proposal.v1.json", PROPOSAL)
    proposal = models.Proposal.model_validate(PROPOSAL)
    assert proposal.cash_reservation == Decimal("2003.00")
    dumped = dump(proposal)
    check_schema("proposal.v1.json", dumped)
    assert dumped == PROPOSAL
    canonical = json.dumps(dumped, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    digest = "sha256:" + hashlib.sha256(canonical.encode()).hexdigest()
    assert digest == NUMERIC["canonical_digest"]["proposal_case"]["digest"]


@pytest.mark.parametrize("bad", [2003.0, "1e3", "NaN", " 1.0", "01.5"])
def test_decimals_are_strict_strings(bad):
    with pytest.raises(ValidationError):
        models.Proposal.model_validate({**PROPOSAL, "cash_reservation": bad})


def test_event_envelope_example():
    example = load(SCHEMAS / "event-envelope.v1.json")["examples"][0]
    event = models.EventEnvelope.model_validate(example)
    dumped = dump(event)
    check_schema("event-envelope.v1.json", dumped)
    assert dumped["type"] == "strategy.selected"
    assert set(dumped) >= set(example)


def test_event_types_and_tools_match_schemas():
    envelope = load(SCHEMAS / "event-envelope.v1.json")
    assert list(models.EventType.__value__.__args__) == envelope["properties"]["type"]["enum"]
    profile = load(SCHEMAS / "model-profile.v1.json")
    tools = profile["properties"]["tools"]["items"]["enum"]
    assert list(models.ToolName.__value__.__args__) == tools


def test_model_profile_and_run_context():
    profile = {
        "role": "challenger",
        "environment": "paper",
        "profile_id": "paper.challenger",
        "revision": 1,
        "provider": "openrouter",
        "provider_id": RUN_ID,
        "model_ref": "router-model-demo",
        "reasoning": {"kind": "effort", "value": "default"},
        "limits": {
            "max_output_tokens": 1800,
            "timeout_ms": 15000,
            "max_attempts": 2,
            "context_tokens": 8192,
        },
        "budget": {"currency": "USD", "max_call": "0.08", "max_day": "3.00"},
        "tools": ["evidence.read", "scenario.evaluate"],
        "prompt_ref": "challenger@1",
        "prompt_body": "Challenge.",
        "secret_ref": "fixture",
        "fallback_routes": [],
        "harness": {"research_rounds": 2, "retry_limit": 1, "memory_scope": "Run and mandate"},
    }
    check_schema("model-profile.v1.json", profile)
    assert dump(models.ModelProfile.model_validate(profile)) == profile
    context = {
        "run_id": RUN_ID,
        "display_id": "R-1042",
        "tenant_id": RUN_ID,
        "account_id": RUN_ID,
        "environment": "paper",
        "variant": "full_team",
        "fixture": "earnings-session",
        "seed": 42,
        "graph_revision": "desk-graph@1",
        "required_roles": ["coordinator"],
        "mandate": {
            "mandate_id": RUN_ID,
            "revision": 1,
            "name": "Event-driven equities",
            "authority": "review",
            "policy_digest": "sha256:" + "0" * 64,
            "capital": "2050.00",
            "planned_loss": "25.00",
            "stress_limit": "55.00",
            "daily_model_budget": "3.00",
            "strategy_version_ids": ["event-continuation@3"],
            "max_spread_bp": "15",
            "per_run_model_cap": "1.00",
            "per_call_model_cap": "0.40",
        },
        "snapshot": {
            "snapshot_id": "s",
            "session_id": "earnings-session-v1",
            "as_of": "2026-11-20T15:10:00Z",
            "digest": "sha256:" + "0" * 64,
            "evidence_refs": ["E-14@1"],
            "security_master_rev": "1",
            "calendar_rev": "1",
            "feature_versions": ["features@1"],
            "strategy_versions": [{"id": "event-continuation@3", "digest": "d"}],
        },
        "profiles": [profile],
        "budgets": {"run": "1.00"},
        "clock": {"session_start": "2026-11-20T15:00:00Z", "bar": 0, "clock_kind": "simulated"},
    }
    assert dump(models.RunContext.model_validate(context)) == context
    extended = {
        **context,
        "exit_policy": load(ROOT / "strategies" / "event-continuation" / "manifest.json")[
            "exit_policy"
        ],
        "decision_ttl_s": 60,
        "profiles": [
            {
                **profile,
                "fallback_routes": [
                    {
                        "provider_id": RUN_ID,
                        "model_ref": "m",
                        "endpoint": "http://localhost:11434",
                        "provider_type": "ollama",
                    }
                ],
            }
        ],
    }
    check_schema("model-profile.v1.json", extended["profiles"][0])
    assert dump(models.RunContext.model_validate(extended)) == extended


# Internal API shapes added by the fix wave, with the shared instances of contracts/examples.
EXAMPLES = {
    e["name"]: e["instance"]
    for e in load(ROOT / "contracts" / "examples" / "fix-wave.json")["examples"]
}


@pytest.mark.parametrize(
    ("example", "model"),
    [
        ("node result", "NodeResult"),
        ("session provider credential", "ProviderCredential"),
        ("usage reconcile body", "UsageReconcile"),
        ("settled attempt", "SettledAttempt"),
        ("model check job payload", "ModelCheckJob"),
        ("probe job detail", "ModelCheckJobDetail"),
        ("profile test job detail", "ModelCheckJobDetail"),
        ("model check result", "ModelCheckResult"),
        ("break.dispositioned event", "EventEnvelope"),
    ],
)
def test_fix_wave_examples_round_trip(example, model):
    data = EXAMPLES[example]
    dumped = dump(getattr(models, model).model_validate(data))
    assert {k: dumped[k] for k in data if k not in ("occurred_at", "recorded_at")} == {
        k: v for k, v in data.items() if k not in ("occurred_at", "recorded_at")
    }


def test_fix_wave_nested_models():
    pending = EXAMPLES["pending usage attempts"]["items"][0]
    assert dump(models.PendingUsageAttempt.model_validate(pending)) == pending
    event = EXAMPLES["role event with audit fields"]
    call = event["tool_calls"][0]
    cite = event["evidence"][0]
    assert dump(models.ToolCall.model_validate(call)) == call
    assert dump(models.EvidenceCitation.model_validate(cite)) == cite
    assert dump(models.ToolCall.model_validate({"tool": "news.read"})) == {"tool": "news.read"}
    assert "key" not in dump(
        models.ProviderCredential.model_validate(
            {"provider_type": "openai", "endpoint": "https://api.openai.com", "method": "vault"}
        )
    )


def test_provider_credential_key_is_not_in_repr():
    credential = models.ProviderCredential.model_validate(EXAMPLES["session provider credential"])
    assert "demo-placeholder" not in repr(credential)


def test_fixture_ids_match_the_contract_enum() -> None:
    from typing import get_args

    defs = load(SCHEMAS / "defs.v1.json")["$defs"]["FixtureId"]["enum"]
    assert set(get_args(models.FixtureId.__value__)) == set(defs)


@pytest.mark.parametrize("fixture", ["earnings-session", "earnings-session-t2", None])
def test_run_context_accepts_every_contract_fixture(fixture: str | None) -> None:
    from conftest import FakeDesk

    body = FakeDesk().context()
    body["fixture"] = fixture
    assert models.RunContext.model_validate(body).fixture == fixture


def test_run_context_rejects_an_unknown_fixture() -> None:
    from conftest import FakeDesk

    body = FakeDesk().context()
    body["fixture"] = "earnings-session-t3"
    with pytest.raises(ValidationError):
        models.RunContext.model_validate(body)
