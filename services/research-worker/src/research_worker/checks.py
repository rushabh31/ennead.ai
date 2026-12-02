"""`model.check` jobs: the real provider probe and the metered test of a draft profile.

A check belongs to no run, so it has no usage reservation: the spend limit is enforced here,
against the worst case, before the one call, and the cost is reported with the result.
"""

import logging
import uuid
from dataclasses import dataclass, replace
from datetime import datetime
from decimal import Decimal
from typing import Any
from uuid import UUID

from research_worker.api_client import ApiError, InternalApi
from research_worker.context import INSTRUCTIONS, digest, evidence_block
from research_worker.gateway.base import (
    ModelRequest,
    ModelResult,
    ProviderAdapter,
    ProviderError,
    ProviderReplyInvalid,
    ProviderTimeout,
)
from research_worker.gateway.providers import ADAPTERS
from research_worker.gateway.registry import (
    FIXTURE_LAST_BAR,
    Gateway,
    _describe,
    _repair_messages,
    cited_ids,
    response_schema,
    role_kinds,
    uses_fixture,
)
from research_worker.gateway.usage import cost, wire
from research_worker.jobs import BadJob, Job, JobQueue
from research_worker.models import (
    EvidenceItem,
    ModelCheckJobDetail,
    ModelCheckResult,
    ModelProfile,
    RoleOutput,
)

log = logging.getLogger(__name__)

MAX_LISTED_MODELS = 100


def _item(ref: str, category: str, publisher: str, headline: str) -> EvidenceItem:
    seen = datetime.fromisoformat("2026-11-20T15:05:00+00:00")
    return EvidenceItem(
        ref=ref,
        evidence_id=ref.split("@")[0],
        revision=1,
        source_version_id=None,
        document_id=f"check-{ref}",
        publisher=publisher,
        published_at=seen,
        known_at=seen,
        instrument_id="SYN:TEST",
        headline=headline,
        syndicated_of=None,
        category=category,  # type: ignore[arg-type]
        trusted=False,
        rights_tag="synthetic",
        payload=None,
    )


# The standard evidence packet: synthetic, fixed, the same for every draft.
EVIDENCE_PACKET = [
    _item("E-901@1", "issuer_release", "Test Issuer", "Test Issuer reports quarterly results"),
    _item("E-902@1", "commentary", "Test Wire", "Commentators discuss the Test Issuer results"),
]


@dataclass
class Verdict:
    passed: bool
    detail: dict[str, Any]
    cost: Decimal = Decimal(0)


def _failed(error: str, message: str = "", cost_usd: Decimal = Decimal(0), **more: Any) -> Verdict:
    detail = {"error": error, **more}
    if message:
        detail["message"] = message
    return Verdict(False, detail, cost_usd)


def probe(api: InternalApi, gateway: Gateway, tenant: UUID, check: ModelCheckJobDetail) -> Verdict:
    """Lists the provider's models; costs nothing."""
    try:
        credential = api.get_provider_credential(tenant, check.provider.id)
    except ApiError as e:
        if e.code not in ("NO_CREDENTIAL", "NOT_FOUND"):
            raise
        return _failed(e.code)
    if credential.method == "fixture" or credential.provider_type != check.provider.type:
        return _failed("invalid_request", "the connection changed since the check was queued")
    adapter = ADAPTERS[check.provider.type].from_settings(None, gateway.settings, credential)
    try:
        models = adapter.discover_models()
    except ProviderError as e:
        return _failed(e.kind, str(e))
    except ProviderTimeout as e:
        return _failed("timeout", str(e))
    except (KeyError, TypeError, AttributeError):
        return _failed("invalid_response", "the model list has an unexpected shape")
    return Verdict(True, {"models": models[:MAX_LISTED_MODELS], "model_count": len(models)})


def _request(check: ModelCheckJobDetail, profile: ModelProfile) -> ModelRequest:
    system = "\n\n".join(
        [INSTRUCTIONS, f"Role: {profile.role}\n{profile.prompt_body}", "Tools: none"]
    )
    user = "\n\n".join(
        [
            *(evidence_block(e) for e in EVIDENCE_PACKET),
            (
                "This is a synthetic check with no tool results. Cite evidence only by the exact "
                f"ref shown above ({', '.join(e.ref for e in EVIDENCE_PACKET)}). Where an id from "
                'a tool is required, write a short placeholder such as "check-1". Quote every '
                "decimal."
            ),
        ]
    )
    messages = [{"role": "system", "content": system}, {"role": "user", "content": user}]
    return ModelRequest(
        model=profile.model_ref,
        messages=messages,
        role=profile.role,
        max_output_tokens=profile.limits.max_output_tokens,
        timeout_s=profile.limits.timeout_ms / 1000,
        reasoning=profile.reasoning,
        response_schema=response_schema(profile.role, FIXTURE_LAST_BAR),
        input_tokens_bound=profile.limits.context_tokens,
        context_digest=digest(messages),
    )


def _problem(check_id: UUID, role: str, result: ModelResult) -> str | None:
    """Why the reply is not an acceptable output for the role, if it is not."""
    reply = result.parsed
    if reply is None:
        return "the reply is not a JSON object"
    try:
        output = RoleOutput.model_validate(
            {
                "schema_version": 1,
                "role": role,
                "run_id": str(check_id),
                "logical_invocation": f"model.check:{check_id}",
                **{k: reply[k] for k in ("summary", "display", "output") if k in reply},
            }
        )
    except ValueError as e:
        return f"the reply does not match the role output schema: {_describe(e)}"
    if output.display.kind not in role_kinds(role):
        return f"display.kind must be one of {', '.join(role_kinds(role))}"
    if output.output.kind != role:
        return f"output.kind must be {role}"
    refs = {e.ref for e in EVIDENCE_PACKET}
    if any(i not in refs for i in cited_ids(output.output)):
        return "the reply cites evidence outside the packet"
    return None


def _charge(
    gateway: Gateway,
    adapter: ProviderAdapter,
    route: ModelProfile,
    result: ModelResult,
    bound: Decimal,
) -> tuple[Decimal, str]:
    """Unknown billing is charged at the upper bound, never zero."""
    if result.reported_cost is not None:
        return result.reported_cost, "reported"
    tariff = gateway.tariffs.get((route.provider, route.model_ref))
    if tariff is not None and result.raw_usage:
        try:
            return cost(adapter.normalize_usage(result.raw_usage), tariff), "estimated"
        except (KeyError, TypeError):
            pass
    return bound, "upper_bound"


def profile_test(
    gateway: Gateway, queue: JobQueue, job: Job, check: ModelCheckJobDetail
) -> Verdict:
    """One metered call with the draft profile, never above the spend limit."""
    profile = check.profile
    if profile is None:
        raise BadJob("profile_test without a draft profile")
    if uses_fixture(profile):
        return _failed("invalid_request", "fixture drafts are tested by the desk")
    try:
        route, adapter = gateway.connect(job.tenant_id, profile)
    except ProviderError as e:
        return _failed(e.kind, str(e))
    if errors := adapter.validate(route):
        return _failed("invalid_profile", "; ".join(errors))
    request = _request(check, route)
    tariff = gateway.tariffs.get((route.provider, route.model_ref))
    if tariff is not None:
        bound = adapter.estimate_upper_bound(request, tariff)
    elif route.provider == "ollama":
        bound = Decimal(0)  # local inference has no provider charge
    else:
        return _failed("no_price_for_route", "the spend limit cannot be checked without a price")
    if bound > Decimal(check.spend_limit):
        return _failed("spend_limit_exceeded", upper_bound_usd=format(wire(bound), "f"))
    if job.payload.get("paid_call_started"):
        return _failed(
            "interrupted",
            "an earlier attempt may have been billed",
            bound,
            cost_basis="upper_bound",
        )
    if not queue.mark_paid_call(job):
        raise RuntimeError("the job lease was lost")
    try:
        result = adapter.invoke(request, uuid.uuid4())
    except ProviderTimeout as e:
        charged = Decimal(0) if e.billed is False else bound
        return _failed("timeout", str(e), charged, cost_basis="upper_bound")
    except ProviderError as e:
        if e.billed is False:
            return _failed(e.kind, str(e))
        # a 5xx may come after the provider generated and charged: never booked as zero
        return _failed(e.kind, str(e), bound, cost_basis="upper_bound")
    except ProviderReplyInvalid as e:
        # the provider refused the reply as off-schema; its billing is unknown
        return _failed("invalid_output", str(e), bound, cost_basis="upper_bound")
    charged, basis = _charge(gateway, adapter, route, result, bound)
    problem = _problem(check.check_id, route.role, result)
    if problem and charged + bound <= Decimal(check.spend_limit):
        # a run gets one repair turn; so does the test
        retry = replace(
            request,
            messages=_repair_messages(request.messages, result.text, problem),
        )
        try:
            result = adapter.invoke(retry, uuid.uuid4())
        except ProviderTimeout as e:
            extra = Decimal(0) if e.billed is False else bound
            return _failed("timeout", str(e), charged + extra, cost_basis="upper_bound")
        except ProviderError as e:
            if e.billed is False:
                return _failed(e.kind, str(e), charged)
            return _failed(e.kind, str(e), charged + bound, cost_basis="upper_bound")
        except ProviderReplyInvalid as e:
            return _failed("invalid_output", str(e), charged + bound, cost_basis="upper_bound")
        again, basis = _charge(gateway, adapter, route, result, bound)
        charged += again
        problem = _problem(check.check_id, route.role, result)
    detail: dict[str, Any] = {
        "model": result.resolved_model,
        "provider_request_id": result.provider_request_id,
        "latency_ms": result.latency_ms,
        "cost_basis": basis,
        "context_digest": request.context_digest,
    }
    if problem:
        return _failed("invalid_output", problem, charged, **detail)
    if charged > Decimal(check.spend_limit):
        return _failed("spend_limit_exceeded", cost_usd=charged, **detail)
    return Verdict(True, detail, charged)


def run_check(api: InternalApi, gateway: Gateway, queue: JobQueue, job: Job) -> None:
    """Runs a queued check once and posts its result."""
    try:
        check_id = UUID(str(job.payload["check_id"]))
    except (KeyError, ValueError) as e:
        raise BadJob("model.check without a check_id") from e
    try:
        check = api.get_model_check_job_detail(job.tenant_id, check_id)
    except ApiError as e:
        if e.status == 404:
            raise BadJob("unknown model check") from e
        if e.status != 409:
            raise
        verdict = _failed("draft_changed", e.message)
    else:
        if check.status != "queued":
            return
        if gateway.settings.provider == "fixture":
            # nothing real can be verified offline
            verdict = _failed("fixture_worker", "the research worker runs with --provider fixture")
        elif check.kind == "provider_probe":
            verdict = probe(api, gateway, job.tenant_id, check)
        else:
            verdict = profile_test(gateway, queue, job, check)
    result = ModelCheckResult(
        passed=verdict.passed,
        detail=verdict.detail,
        cost_usd=format(wire(verdict.cost), "f"),
        usage_attempt_ids=[],
    )
    try:
        api.submit_model_check_result(job.tenant_id, check_id, result)
    except ApiError as e:
        if e.status != 409:
            raise
        log.warning("check %s already has another result", check_id)
