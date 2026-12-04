"""Owner: task E. Typed httpx client for every internal.v1 operation.

Method names are the operationIds in snake_case (researchHeartbeat is `heartbeat`). The client
does not retry: failed jobs are re-leased and every write is idempotent on the server.
"""

from collections.abc import Sequence
from datetime import datetime
from decimal import Decimal
from typing import Any
from uuid import UUID

import httpx
from pydantic import ValidationError

from research_worker.models import (
    EvidenceCitation,
    EvidenceItem,
    FeatureSet,
    ModelCheckJobDetail,
    ModelCheckResult,
    NodeResult,
    PendingUsageAttempt,
    Proposal,
    ProposalOutcome,
    ProviderCredential,
    Ranking,
    RoleOutput,
    RunContext,
    SizingResult,
    ToolCall,
    UsageAttemptStart,
    UsageReconcile,
    UsageSettle,
)


class ApiError(Exception):
    def __init__(self, status: int, code: str, message: str):
        super().__init__(f"{status} {code}: {message}")
        self.status = status
        self.code = code
        self.message = message


class InternalApi:
    def __init__(self, base_url: str, service_token: str, timeout_s: float = 10.0):
        self._client = httpx.Client(
            base_url=base_url.rstrip("/") + "/internal/v1",
            headers={"Authorization": f"Bearer {service_token}"},
            timeout=timeout_s,
        )

    def close(self) -> None:
        self._client.close()

    def _call(
        self,
        method: str,
        path: str,
        tenant_id: UUID | None = None,
        body: dict[str, Any] | None = None,
        params: dict[str, str] | None = None,
    ) -> Any:
        headers = {"X-Desk-Tenant": str(tenant_id)} if tenant_id else {}
        response = self._client.request(method, path, headers=headers, json=body, params=params)
        if response.is_success:
            return response.json() if response.content else None
        try:
            error = response.json()
            code, message = str(error["code"]), str(error["message"])
        except (ValueError, KeyError, TypeError):
            code, message = "UNAVAILABLE", response.text[:200]
        raise ApiError(response.status_code, code, message)

    def get_run_context(self, tenant_id: UUID, run_id: UUID) -> RunContext:
        return RunContext.model_validate(self._call("GET", f"/runs/{run_id}/context", tenant_id))

    def get_snapshot_evidence(
        self, tenant_id: UUID, snapshot_id: str, ids: Sequence[str] | None = None
    ) -> list[EvidenceItem]:
        data = self._call(
            "GET",
            f"/snapshots/{snapshot_id}/evidence",
            tenant_id,
            params={"ids": ",".join(ids)} if ids else None,
        )
        return [EvidenceItem.model_validate(item) for item in data["items"]]

    def get_snapshot_features(
        self, tenant_id: UUID, snapshot_id: str, instrument_id: str
    ) -> FeatureSet:
        return FeatureSet.model_validate(
            self._call(
                "GET",
                f"/snapshots/{snapshot_id}/features",
                tenant_id,
                params={"instrument_id": instrument_id},
            )
        )

    def score_run(self, tenant_id: UUID, run_id: UUID) -> Ranking:
        return Ranking.model_validate(self._call("POST", f"/runs/{run_id}/score", tenant_id))

    def size_preview(
        self, tenant_id: UUID, run_id: UUID, instrument_id: str, strategy_version: str
    ) -> SizingResult:
        body = {"instrument_id": instrument_id, "strategy_version": strategy_version}
        return SizingResult.model_validate(
            self._call("POST", f"/runs/{run_id}/size-preview", tenant_id, body)
        )

    def evaluate_scenario(
        self,
        tenant_id: UUID,
        run_id: UUID,
        instrument_id: str,
        strategy_version: str,
        quantity: int,
        exit_price: Decimal,
    ) -> dict[str, Any]:
        body = {
            "run_id": str(run_id),
            "instrument_id": instrument_id,
            "strategy_version": strategy_version,
            "quantity": quantity,
            "exit_price": format(exit_price, "f"),
        }
        return self._call("POST", "/scenarios/evaluate", tenant_id, body)

    def append_role_event(
        self,
        tenant_id: UUID,
        run_id: UUID,
        role_output: RoleOutput,
        node_id: str,
        lease_epoch: int,
        input_hash: str,
        occurred_at: datetime,
        usage_attempt_ids: Sequence[str] = (),
        attempt: int = 1,
        tool_calls: Sequence[ToolCall] = (),
        reasoning_tokens: int | None = None,
        evidence: Sequence[EvidenceCitation] = (),
        parent_event_ids: Sequence[str] = (),
        causation_id: str | None = None,
    ) -> dict[str, Any]:
        body = {
            "role_output": role_output.model_dump(mode="json", by_alias=True),
            "node_id": node_id,
            "attempt": attempt,
            "lease_epoch": lease_epoch,
            "input_hash": input_hash,
            "occurred_at": occurred_at.isoformat().replace("+00:00", "Z"),
            "usage_attempt_ids": list(usage_attempt_ids),
            "tool_calls": [c.model_dump(mode="json") for c in tool_calls],
            "reasoning_tokens": reasoning_tokens,
            "evidence": [e.model_dump(mode="json") for e in evidence],
            "parent_event_ids": list(parent_event_ids),
            "causation_id": causation_id,
        }
        return self._call("POST", f"/runs/{run_id}/events", tenant_id, body)

    def get_node_result(
        self, tenant_id: UUID, run_id: UUID, logical_invocation: str
    ) -> NodeResult | None:
        """None when nothing is stored for the invocation."""
        try:
            data = self._call("GET", f"/runs/{run_id}/node-results/{logical_invocation}", tenant_id)
        except ApiError as e:
            if e.status == 404:
                return None
            raise
        return NodeResult.model_validate(data)

    def get_provider_credential(self, tenant_id: UUID, provider_id: UUID) -> ProviderCredential:
        data = self._call("GET", f"/providers/{provider_id}/credential", tenant_id)
        try:
            return ProviderCredential.model_validate(data)
        except ValidationError:
            # the validation error would quote the response, which may hold the key
            raise ApiError(502, "UNAVAILABLE", "unreadable provider credential") from None

    def list_pending_usage_attempts(self, tenant_id: UUID) -> list[PendingUsageAttempt]:
        data = self._call("GET", "/usage/attempts", tenant_id, params={"finality": "pending"})
        return [PendingUsageAttempt.model_validate(item) for item in data["items"]]

    def reconcile_usage_attempt(
        self, tenant_id: UUID, attempt_id: UUID, reconcile: UsageReconcile
    ) -> dict[str, Any]:
        body = reconcile.model_dump(mode="json", by_alias=True)
        return self._call("POST", f"/usage/attempts/{attempt_id}/reconcile", tenant_id, body)

    def get_model_check_job_detail(self, tenant_id: UUID, check_id: UUID) -> ModelCheckJobDetail:
        return ModelCheckJobDetail.model_validate(
            self._call("GET", f"/model-checks/{check_id}", tenant_id)
        )

    def submit_model_check_result(
        self, tenant_id: UUID, check_id: UUID, result: ModelCheckResult
    ) -> dict[str, Any]:
        body = result.model_dump(mode="json", by_alias=True)
        return self._call("POST", f"/model-checks/{check_id}/result", tenant_id, body)

    def reserve_usage(
        self,
        tenant_id: UUID,
        run_id: UUID,
        role: str,
        logical_invocation: str,
        max_cost: Decimal,
    ) -> dict[str, Any]:
        body = {
            "run_id": str(run_id),
            "role": role,
            "logical_invocation": logical_invocation,
            "max_cost": format(max_cost, "f"),
        }
        return self._call("POST", "/usage/reservations", tenant_id, body)

    def start_usage_attempt(self, tenant_id: UUID, attempt: UsageAttemptStart) -> UUID:
        body = attempt.model_dump(mode="json", by_alias=True)
        return UUID(self._call("POST", "/usage/attempts", tenant_id, body)["attempt_id"])

    def settle_usage_attempt(
        self, tenant_id: UUID, attempt_id: UUID, settle: UsageSettle
    ) -> dict[str, Any]:
        body = settle.model_dump(mode="json", by_alias=True)
        return self._call("POST", f"/usage/attempts/{attempt_id}/settle", tenant_id, body)

    def submit_proposal(
        self,
        tenant_id: UUID,
        run_id: UUID,
        proposal: Proposal,
        sizing_id: str,
        ranking_id: str,
    ) -> ProposalOutcome:
        body = {
            "proposal": proposal.model_dump(mode="json", by_alias=True),
            "sizing_id": sizing_id,
            "ranking_id": ranking_id,
        }
        return ProposalOutcome.model_validate(
            self._call("POST", f"/runs/{run_id}/proposals", tenant_id, body)
        )

    def abstain_run(
        self, tenant_id: UUID, run_id: UUID, reason_code: str, message: str
    ) -> dict[str, Any]:
        body = {"reason_code": reason_code, "message": message}
        return self._call("POST", f"/runs/{run_id}/abstain", tenant_id, body)

    def record_no_model_call(
        self, tenant_id: UUID, run_id: UUID, role: str, reason_code: str
    ) -> dict[str, Any]:
        """FIX3-NEWS: why a Market role made no model call, by code (the desk owns the words)."""
        body = {"role": role, "reason_code": reason_code}
        return self._call("POST", f"/runs/{run_id}/no-model-call", tenant_id, body)

    def submit_outcome_review(
        self, tenant_id: UUID, run_id: UUID, research_ticket: str | None
    ) -> dict[str, Any]:
        body = {"research_ticket": research_ticket}
        return self._call("POST", f"/runs/{run_id}/review", tenant_id, body)

    def request_run_exit(
        self, tenant_id: UUID, run_id: UUID, quantity: int, reason: str
    ) -> dict[str, Any]:
        """The position monitor asks the desk to sell shares of the run's open position."""
        body = {"quantity": quantity, "reason": reason}
        return self._call("POST", f"/runs/{run_id}/exit", tenant_id, body)

    def get_position_frame(self, tenant_id: UUID, run_id: UUID) -> dict[str, Any]:
        """The paper Market run's position frame (P1): held, pending, cost, stop, mark, generation."""
        frame: dict[str, Any] = self._call("GET", f"/runs/{run_id}/position-frame", tenant_id)
        return frame

    def submit_exit_intent(
        self, tenant_id: UUID, episode_id: UUID, body: dict[str, Any]
    ) -> dict[str, Any]:
        """The position agent names a registered exit policy; the desk computes every level."""
        receipt: dict[str, Any] = self._call(
            "POST", f"/positions/{episode_id}/exit-intents", tenant_id, body
        )
        return receipt

    def ask_team_question(
        self, tenant_id: UUID, run_id: UUID, question: dict[str, Any]
    ) -> dict[str, Any]:
        keys = ("question_id", "kind", "question", "options", "default", "deadline_s")
        body = {k: question[k] for k in keys}
        if question.get("plan_digest") is not None:
            body["plan_digest"] = question["plan_digest"]
        return self._call("POST", f"/runs/{run_id}/questions", tenant_id, body)

    def heartbeat(self, worker_id: str, provider: str) -> None:
        self._call("POST", "/heartbeat", body={"worker_id": worker_id, "provider": provider})
