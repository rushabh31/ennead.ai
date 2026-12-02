"""Owner: task E. Deterministic provider backed by the fixture session file."""

import copy
import json
from decimal import Decimal
from pathlib import Path
from typing import Any
from uuid import UUID

from research_worker.gateway.base import (
    ModelCapabilities,
    ModelRequest,
    ModelResult,
    NormalizedUsage,
    ProviderError,
    ProviderTimeout,
    Tariff,
)
from research_worker.models import ModelProfile

FAULTS = (
    "schema_error_once",
    "schema_error",
    "timeout",
    "timeout_unbilled",
    "timeout_always",
    "outage",
    "hard_objection",
)
PLACEHOLDERS = {
    "<from score tool>": "score",
    "<from scenario tool>": "scenario",
    "<from size-preview tool>": "size_preview",
}


def load_session(fixtures_dir: Path, fixture: str) -> dict[str, Any]:
    return json.loads((fixtures_dir / fixture / "session.json").read_text("utf-8"))


def fault_for(faults: dict[str, str], role: str) -> str | None:
    """Keys are a role, a prefix of one (`quant`, `news`) or `*`."""
    for key, fault in faults.items():
        if key != "*" and (role == key or role.startswith(f"{key}_")):
            return fault
    return faults.get("*")


class FixtureAdapter:
    provider_type = "fixture"

    def __init__(self, fixtures_dir: Path, faults: dict[str, str]):
        self.fixtures_dir = fixtures_dir
        self.faults = faults

    def _role(self, fixture: str, role: str) -> dict[str, Any]:
        if not fixture:
            # A Market run has no fixture session: there is nothing to replay, so no call is
            # made (and nothing is reserved) rather than failing on a missing file.
            raise ProviderError(
                "outage", "the fixture provider has no recording for a Market run", billed=False
            )
        for entry in load_session(self.fixtures_dir, fixture).get("roles", []):
            if entry["key"] == role:
                return entry
        raise ProviderError("outage", f"fixture {fixture} has no role {role}", billed=False)

    def discover_models(self) -> list[str]:
        return ["fixture"]

    def capabilities(self, model: str) -> ModelCapabilities:
        return ModelCapabilities(
            self.provider_type, model, ("effort", "adaptive", "tokens", "toggle")
        )

    def validate(self, profile: ModelProfile) -> list[str]:
        return []

    def estimate_upper_bound(self, request: ModelRequest, tariff: Tariff | None) -> Decimal:
        """The fixture's reported cost is the worst case (design C-08)."""
        return Decimal(self._role(request.fixture, request.role)["cost"])

    def cancel_attempt(self, attempt_id: UUID) -> None:
        return None

    def normalize_usage(self, raw: dict) -> NormalizedUsage:
        return NormalizedUsage(raw["input_tokens"], 0, 0, raw["output_tokens"], 0, "none")

    def invoke(self, request: ModelRequest, attempt_id: UUID) -> ModelResult:
        fault = fault_for(self.faults, request.role)
        first = request.sequence == 1
        if fault == "outage":
            raise ProviderError("outage", "injected outage", billed=False)
        if fault == "timeout_always" or (fault == "timeout" and first):
            raise ProviderTimeout("injected timeout")
        if fault == "timeout_unbilled" and first:
            raise ProviderTimeout("injected unbilled timeout", billed=False)

        entry = self._role(request.fixture, request.role)
        session = load_session(self.fixtures_dir, request.fixture)
        output = copy.deepcopy(session["fixture_provider_outputs"][request.role])
        body = output["output"]
        for key, value in body.items():
            if isinstance(value, str) and value in PLACEHOLDERS:
                tool = PLACEHOLDERS[value]
                body[key] = request.tool_results.get(tool, value)
        if fault == "hard_objection" and request.role == "challenger":
            body["severity"] = "hard"
        text = json.dumps(output)
        parsed: dict | None = output
        if fault == "schema_error" or (fault == "schema_error_once" and first):
            text, parsed = '{"summary": ', None
        raw = {
            "input_tokens": entry["input_tokens"],
            "output_tokens": entry["output_tokens"],
            "reported_cost": entry["cost"],
        }
        return ModelResult(
            text=text,
            parsed=parsed,
            provider_request_id=f"fixture-{attempt_id}",
            resolved_model=request.model,
            raw_usage=raw,
            latency_ms=0,
            finality="final",
            reported_cost=Decimal(entry["cost"]),
        )
