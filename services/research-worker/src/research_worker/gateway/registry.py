"""Owner: task E. Adapter selection and the lifecycle of one role call."""

import logging
import os
import time
from collections.abc import Callable, Mapping
from dataclasses import replace
from datetime import UTC, datetime
from pathlib import Path
from typing import Any
from uuid import UUID

from pydantic import BaseModel, ValidationError

from research_worker.api_client import ApiError, InternalApi
from research_worker.config import Settings
from research_worker.gateway.base import (
    Abstain,
    ModelRequest,
    ModelResult,
    ProviderAdapter,
    ProviderError,
    ProviderReplyInvalid,
    ProviderTimeout,
    Tariff,
)
from research_worker.gateway.fixture import FAULTS, FixtureAdapter
from research_worker.gateway.providers import ADAPTERS
from research_worker.gateway.usage import cost, load_price_table, wire
from research_worker.models import (
    ChallengeOutput,
    CoordinatorOutput,
    ModelProfile,
    MonitorOutput,
    NewsFinding,
    NormalizedUsagePayload,
    PlannerOutput,
    ProviderCredential,
    QuantFinding,
    ReviewOutput,
    RoleOutput,
    RunContext,
    SelectorOutput,
    TechnicalFinding,
    UsageAttemptStart,
    UsageSettle,
)

log = logging.getLogger(__name__)

OUTPUT_MODELS: dict[str, type[BaseModel]] = {
    "coordinator": CoordinatorOutput,
    "news_analyst": NewsFinding,
    "technical_analyst": TechnicalFinding,
    "quant_researcher": QuantFinding,
    "strategy_selector": SelectorOutput,
    "challenger": ChallengeOutput,
    "portfolio_planner": PlannerOutput,
    "position_monitor": MonitorOutput,
    "outcome_reviewer": ReviewOutput,
}
# The kinds a stored role event may carry (the CHECK on trace_event.display_kind). Plan, Dissent,
# Asked and Answered exist only in the projected transcript. Order, Buy, Sell and Gate belong to
# the Rust side, so a role may emit only the kinds below.
STORED_KINDS = ("Observe", "Decision", "Order", "Buy", "Sell", "Gate", "Review")
ROLE_KINDS: dict[str, tuple[str, ...]] = {
    "strategy_selector": ("Decision",),
    "portfolio_planner": ("Decision",),
    "outcome_reviewer": ("Review",),
    "challenger": ("Observe",),
}
FIXTURE_LAST_BAR = 23
MARKET_LAST_BAR = 389
# a model's own deadline may shorten the research envelope, never below this
MIN_DEADLINE_S = 30.0
# Lease epochs partition attempt numbers: the server returns the existing attempt for a repeated
# (invocation, attempt_no), so a replay under a new lease must not reuse one.
ATTEMPTS_PER_LEASE = 100
# the wait before retrying a 429/5xx/413 that named none
RETRY_PAUSE_S = 1.0
# a provider's own wait is honoured only up to this; a longer one sends the call to the next
# route at once (a 90 s rate-limit reset must not stall a role, with or without a deadline)
RETRY_WAIT_CAP_S = 5.0
# a retry needs at least this much of the deadline left after the wait, or the next route takes over
MIN_CALL_S = 2.0


def parse_faults(spec: str) -> dict[str, str]:
    """`DESK_FIXTURE_FAULTS`, e.g. `challenger=schema_error_once,quant=timeout`."""
    faults = {}
    for item in filter(None, (p.strip() for p in spec.split(","))):
        role, _, fault = item.partition("=")
        if fault not in FAULTS:
            raise ValueError(f"unknown fixture fault {item!r}")
        faults[role.strip()] = fault
    return faults


def uses_fixture(profile: ModelProfile) -> bool:
    """A fixture-credential provider."""
    if profile.credential_method is not None:
        return profile.credential_method == "fixture"
    return profile.secret_ref == "fixture"


def adapter_for(
    profile: ModelProfile,
    settings: Settings,
    faults: dict[str, str],
    credential: ProviderCredential | None = None,
) -> ProviderAdapter:
    """The fixture provider setting gives every role the fixture adapter; otherwise each
    profile gets the adapter of its own provider (or the fixture one for fixture credentials)."""
    fixture = credential.method == "fixture" if credential else uses_fixture(profile)
    if settings.provider == "fixture" or fixture:
        return FixtureAdapter(settings.fixtures_dir, faults)
    return ADAPTERS[profile.provider].from_settings(profile, settings, credential)


def _refs(node: Any) -> list[str]:
    """Every `$ref` target under a JSON schema node."""
    if isinstance(node, dict):
        own = [node["$ref"]] if isinstance(node.get("$ref"), str) else []
        return own + [ref for value in node.values() for ref in _refs(value)]
    if isinstance(node, list):
        return [ref for value in node for ref in _refs(value)]
    return []


def role_kinds(role: str) -> tuple[str, ...]:
    return ROLE_KINDS.get(role, ("Observe",))


def response_schema(role: str, last_bar: int = MARKET_LAST_BAR) -> dict:
    """What a model must return: the envelope fields are filled in by the gateway.
    `display.kind` is limited to the kinds this role may store and `display.bar` to the run
    clock's range (0..23 on a fixture run, up to the close minute on a Market run)."""
    body = OUTPUT_MODELS[role].model_json_schema(mode="serialization")
    defs = body.pop("$defs", {})
    envelope = RoleOutput.model_json_schema(mode="serialization")["$defs"]
    # RoleDisplay and everything it refers to (TapeKind): a real provider resolves every $ref
    # and refuses the call when one dangles.
    pending = ["RoleDisplay"]
    while pending:
        name = pending.pop()
        if name in defs and name != "RoleDisplay":
            continue
        defs[name] = envelope[name]
        pending += [
            ref.removeprefix("#/$defs/")
            for ref in _refs(envelope[name])
            if ref.removeprefix("#/$defs/") not in defs
        ]
    display = defs["RoleDisplay"] = {**defs["RoleDisplay"]}
    properties = display["properties"] = {**display["properties"]}
    properties["kind"] = {"type": "string", "enum": list(role_kinds(role))}
    properties["bar"] = {**properties["bar"], "maximum": last_bar}
    if not any("TapeKind" in ref for ref in _refs([display, body, *defs.values()])):
        defs.pop("TapeKind", None)
    return {
        "type": "object",
        "additionalProperties": False,
        "required": ["summary", "display", "output"],
        "properties": {
            "summary": {"type": "string", "maxLength": 400},
            "display": {"$ref": "#/$defs/RoleDisplay"},
            "output": body,
        },
        "$defs": defs,
    }


def logical_invocation(role: str, node_id: str, round_: int) -> str:
    return f"{role}:{node_id}:{round_}"


def cited_ids(body: object) -> list[str]:
    """The evidence ids a role output cites."""
    if isinstance(body, NewsFinding):
        return body.evidence_ids + body.contradiction_ids
    if isinstance(body, PlannerOutput):
        return body.citations
    if isinstance(body, ChallengeOutput):
        return [i for o in body.objections for i in o.evidence_ids]
    return []


class Gateway:
    def __init__(
        self,
        api: InternalApi,
        settings: Settings,
        faults: dict[str, str] | None = None,
        adapters: Callable[..., ProviderAdapter] = adapter_for,
        clock: Callable[[], float] = time.time,
        tariffs: Mapping[tuple[str, str], Tariff] | None = None,
        sleep: Callable[[float], None] = time.sleep,
    ):
        self.api = api
        self.settings = settings
        self.clock = clock
        self.sleep = sleep
        self._adapters = adapters
        if faults is None:
            faults = parse_faults(os.environ.get("DESK_FIXTURE_FAULTS", ""))
        self.faults = faults
        if tariffs is None:
            table = os.environ.get("DESK_PRICE_TABLE")
            tariffs = load_price_table(Path(table)) if table else {}
        self.tariffs = tariffs
        self._results: dict[tuple[UUID, str], RoleOutput] = {}
        self._attempts: dict[tuple[UUID, str], list[str]] = {}
        self._notes: dict[tuple[UUID, str], list[str]] = {}
        self._reasoning: dict[tuple[UUID, str], int] = {}

    def attempt_ids(self, run_id: UUID, invocation: str) -> list[str]:
        return list(self._attempts.get((run_id, invocation), []))

    def route_notes(self, run_id: UUID, invocation: str) -> list[str]:
        """Why routes of this invocation were not used, as `<primary|fallback>:<reason>`."""
        return list(self._notes.get((run_id, invocation), []))

    def reasoning_tokens(self, run_id: UUID, invocation: str) -> int | None:
        """As the provider reported them; None when it itemised none."""
        return self._reasoning.get((run_id, invocation))

    def stored_result(
        self, ctx: RunContext, role: str, node_id: str, round_: int = 1
    ) -> RoleOutput | None:
        """The accepted result the desk already holds: it is reused, never bought again. A failed
        lookup raises, so nothing is spent while the answer is unknown."""
        found = self.api.get_node_result(
            ctx.tenant_id, ctx.run_id, logical_invocation(role, node_id, round_)
        )
        if found is None or found.status != "accepted":
            return None
        return RoleOutput.model_validate(found.result_ref["role_output"])

    def connect(self, tenant_id: UUID, route: ModelProfile) -> tuple[ModelProfile, ProviderAdapter]:
        """The adapter of a route, with the provider's current connection and credential.
        Raises ProviderError when the desk holds no usable credential."""
        if self.settings.provider == "fixture" or uses_fixture(route):
            return route, self._adapters(route, self.settings, self.faults)
        try:
            credential = self.api.get_provider_credential(tenant_id, route.provider_id)
        except ApiError as e:
            if e.code not in ("NO_CREDENTIAL", "NOT_FOUND"):
                raise
            raise ProviderError(e.code, "no usable provider credential", billed=False) from e
        if credential.provider_type != route.provider:
            raise ProviderError("invalid_request", "the provider type has changed", billed=False)
        route = route.model_copy(
            update={"endpoint": credential.endpoint, "credential_method": credential.method}
        )
        return route, self._adapters(route, self.settings, self.faults, credential)

    def _profile(self, ctx: RunContext, role: str) -> ModelProfile:
        for profile in ctx.profiles:
            if profile.role == role:
                return profile
        raise Abstain("SCHEMA_FAILURE", f"no pinned profile for {role}")

    def _routes(self, ctx: RunContext, profile: ModelProfile) -> list[tuple[str, ModelProfile]]:
        """The primary route, then the listed fallbacks. A fallback names its endpoint and
        provider type; an older context lends them from a pinned profile of the same provider."""
        routes = [("primary", profile)]
        for fallback in profile.fallback_routes:
            donor = next((p for p in ctx.profiles if p.provider_id == fallback.provider_id), None)
            if donor is None and fallback.provider_id == profile.provider_id:
                donor = profile
            provider = fallback.provider_type or (donor.provider if donor else None)
            if provider is None:
                log.warning("fallback provider %s is unknown; skipped", fallback.provider_id)
                continue
            endpoint = fallback.endpoint or (donor.endpoint if donor else None)
            route = profile.model_copy(
                update={
                    "provider": provider,
                    "provider_id": fallback.provider_id,
                    "endpoint": endpoint,
                    "secret_ref": donor.secret_ref if donor else None,
                    "credential_method": donor.credential_method if donor else None,
                    "model_ref": fallback.model_ref,
                    # reasoning settings do not transfer between providers
                    "reasoning": profile.reasoning.model_copy(
                        update={"kind": "none", "value": "default"}
                    ),
                }
            )
            routes.append((f"fallback:{fallback.provider_id}", route))
        return routes

    def _tariff(self, profile: ModelProfile) -> Tariff | None:
        return self.tariffs.get((profile.provider, profile.model_ref))

    def reserve(
        self,
        ctx: RunContext,
        role: str,
        node_id: str,
        round_: int = 1,
    ) -> UUID:
        """Reserve the worst case for one invocation (idempotent per logical invocation)."""
        profile = self._profile(ctx, role)
        adapter = self._adapters(profile, self.settings, self.faults)
        bound = ModelRequest(
            model=profile.model_ref,
            role=role,
            fixture=ctx.fixture or "",
            max_output_tokens=profile.limits.max_output_tokens,
            input_tokens_bound=profile.limits.context_tokens,
        )
        tariff = self._tariff(profile)
        try:
            if adapter.provider_type == "fixture":
                max_cost = adapter.estimate_upper_bound(bound, tariff)  # type: ignore[arg-type]
            else:
                max_cost = min(profile.budget.max_call, ctx.mandate.per_call_model_cap)
                if tariff is not None:
                    max_cost = min(max_cost, adapter.estimate_upper_bound(bound, tariff))
        except ProviderError as e:
            raise Abstain("PROVIDER_OUTAGE", str(e)) from e
        if adapter.provider_type != "fixture" and max_cost <= 0:
            # A real call is never reserved at zero (a per-call cap of 0, a zero-rate tariff):
            # its billing, if unknown, could then only be capped at 0.00, and unknown billing is
            # never booked as zero. Refused before any money moves, as `autonomy/metered.py` does.
            raise Abstain("BUDGET_EXHAUSTED", "no budget left for this call")
        try:
            reservation = self.api.reserve_usage(
                ctx.tenant_id,
                ctx.run_id,
                role,
                logical_invocation(role, node_id, round_),
                wire(max_cost),
            )
        except ApiError as e:
            raise _spend_refusal(e) from e
        return UUID(reservation["reservation_id"])

    def invoke_role(
        self,
        ctx: RunContext,
        role: str,
        node_id: str,
        request: ModelRequest,
        round_: int = 1,
    ) -> RoleOutput:
        """Dedupe (this process, then the desk's stored result), reserve, attempt, settle,
        validate + one repair, fallback."""
        invocation = logical_invocation(role, node_id, round_)
        key = (ctx.run_id, invocation)
        if key in self._results:
            return self._results[key]
        stored = self.stored_result(ctx, role, node_id, round_)
        if stored is not None:
            self._results[key] = stored
            return stored
        profile = self._profile(ctx, role)
        reservation = self.reserve(ctx, role, node_id, round_)
        self._attempts[key] = []
        self._notes[key] = []
        self._reasoning.pop(key, None)
        messages = list(request.messages)
        sequence = 0
        repaired = False
        failure = Abstain("PROVIDER_OUTAGE", f"no usable model route for {role}")

        for route_name, route in self._routes(ctx, profile):
            kind = route_name.partition(":")[0]
            try:
                route, adapter = self.connect(ctx.tenant_id, route)
            except ProviderError as e:
                self._notes[key].append(f"{kind}:{e.kind}")
                failure = Abstain("PROVIDER_OUTAGE", f"{role}: {kind} route: {e.kind}")
                continue
            errors = adapter.validate(route)
            if errors:
                self._notes[key].append(f"{kind}:invalid_route")
                failure = Abstain("PROVIDER_OUTAGE", "; ".join(errors))
                continue
            tries = 0
            while tries < route.limits.max_attempts:
                tries += 1
                sequence += 1
                timeout = route.limits.timeout_ms / 1000
                if request.deadline is not None:
                    remaining = request.deadline - self.clock()
                    if remaining <= 0:
                        raise Abstain("DEADLINE", f"research deadline passed before {role}")
                    timeout = min(timeout, remaining)
                call = replace(
                    request,
                    model=route.model_ref,
                    messages=messages,
                    role=role,
                    fixture=ctx.fixture or "",
                    max_output_tokens=route.limits.max_output_tokens,
                    timeout_s=timeout,
                    reasoning=route.reasoning,
                    response_schema=response_schema(role, self._last_bar(ctx)),
                    sequence=sequence,
                )
                attempt_no = (request.lease_epoch - 1) * ATTEMPTS_PER_LEASE + sequence
                attempt_id = self._start(
                    ctx, role, invocation, reservation, attempt_no, route_name, route, adapter, call
                )
                self._attempts[key].append(str(attempt_id))
                try:
                    result = adapter.invoke(call, attempt_id)
                except ProviderTimeout as e:
                    unbilled = e.billed is False
                    self._settle(
                        ctx,
                        attempt_id,
                        UsageSettle(
                            finality="failed_unbilled" if unbilled else "pending", raw_usage=None
                        ),
                    )
                    failure = Abstain("DEADLINE", f"{role} timed out")
                    continue
                except ProviderReplyInvalid as e:
                    # The provider refused the reply with HTTP 400 and no usage: whether the
                    # rejected request was billed is unknown, and unknown billing is never booked
                    # as zero. It settles `pending`; the reconciler caps it at the reservation's
                    # max_cost (cost basis `upper_bound`, R-F F10). A provider with no cost lookup
                    # (Groq) is capped on the next sweep, so the receipt still goes final.
                    # `checks.py` charges the upper bound for the same refusal.
                    self._settle(ctx, attempt_id, UsageSettle(finality="pending", raw_usage=None))
                    reply = replace_text(e.text)
                    if repaired:
                        raise Abstain("SCHEMA_FAILURE", f"{role}: {e}") from e
                    repaired = True
                    tries -= 1  # the one repair is not a transport retry
                    messages = _repair_messages(request.messages, reply, str(e))
                    continue
                except ProviderError as e:
                    # `failed_unbilled` only where the provider certainly did not run the request
                    # (never sent, 401/403/404/429, a 4xx that rejects the request itself). After
                    # a 5xx the provider may have generated and charged: unknown billing is never
                    # booked as zero, so the attempt settles `pending` and the reconciler looks
                    # the cost up or caps it at the reservation's max_cost (basis `upper_bound`).
                    unbilled = e.billed is False
                    self._settle(
                        ctx,
                        attempt_id,
                        UsageSettle(
                            finality="failed_unbilled" if unbilled else "pending", raw_usage=None
                        ),
                    )
                    self._notes[key].append(f"{kind}:{e.kind}: {e}")
                    failure = Abstain("PROVIDER_OUTAGE", f"{role}: {e}")
                    if e.retryable and tries < route.limits.max_attempts:
                        wait = e.retry_after if e.retry_after is not None else RETRY_PAUSE_S
                        wait = max(0.0, wait)
                        fits = wait <= RETRY_WAIT_CAP_S and (
                            request.deadline is None
                            or request.deadline - self.clock() - wait >= MIN_CALL_S
                        )
                        if fits:
                            self.sleep(wait)
                            continue
                    break  # next route
                except Exception:
                    # unknown outcome: keep the reservation
                    self._settle(ctx, attempt_id, UsageSettle(finality="pending", raw_usage=None))
                    raise
                settle = self._usage(route, adapter, result)
                self._settle(ctx, attempt_id, settle)
                used = settle.normalized
                if used and used.reasoning is not None and used.reasoning_billing != "none":
                    self._reasoning[key] = self._reasoning.get(key, 0) + used.reasoning
                try:
                    output = self._validate(ctx, role, invocation, call, result)
                except ValueError as e:
                    problem = _describe(e)
                    if repaired:
                        raise Abstain("SCHEMA_FAILURE", f"{role}: {problem}") from e
                    repaired = True
                    tries -= 1  # the one repair is not a transport retry
                    messages = _repair_messages(request.messages, result.text, problem)
                    continue
                self._results[key] = output
                return output
        raise failure

    def _last_bar(self, ctx: RunContext) -> int:
        return MARKET_LAST_BAR if ctx.is_market else FIXTURE_LAST_BAR

    def _start(
        self,
        ctx: RunContext,
        role: str,
        invocation: str,
        reservation: UUID,
        attempt_no: int,
        route_name: str,
        route: ModelProfile,
        adapter: ProviderAdapter,
        call: ModelRequest,
    ) -> UUID:
        start = UsageAttemptStart(
            reservation_id=reservation,
            run_id=ctx.run_id,
            role=route.role,
            logical_invocation=invocation,
            attempt_no=attempt_no,
            provider_type=adapter.provider_type,
            route=route_name,
            requested_model=route.model_ref,
            profile_id=route.profile_id,
            profile_revision=route.revision,
            prompt_digest=call.prompt_digest,
            context_digest=call.context_digest,
            included_source_ids=call.included_ids,
            excluded_source_ids=call.excluded_ids,
            requested_at=datetime.now(UTC),
            is_fixture=adapter.provider_type == "fixture",
        )
        try:
            return self.api.start_usage_attempt(ctx.tenant_id, start)
        except ApiError as e:
            raise _spend_refusal(e) from e

    def _settle(self, ctx: RunContext, attempt_id: UUID, settle: UsageSettle) -> None:
        self.api.settle_usage_attempt(ctx.tenant_id, attempt_id, settle)

    def _usage(
        self, route: ModelProfile, adapter: ProviderAdapter, result: ModelResult
    ) -> UsageSettle:
        fields: dict = {
            "raw_usage": result.raw_usage or None,
            "provider_request_id": result.provider_request_id,
            "resolved_model": result.resolved_model,
            "observed_latency_ms": result.latency_ms,
        }
        finality = result.finality
        if result.reported_cost is not None:
            fields["reported_cost"] = wire(result.reported_cost)
        if result.raw_usage:
            try:
                usage = adapter.normalize_usage(result.raw_usage)
            except (KeyError, TypeError):
                finality = "pending"
            else:
                fields["normalized"] = NormalizedUsagePayload(**vars(usage))
                tariff = self._tariff(route)
                if tariff is not None and adapter.provider_type != "fixture":
                    fields["estimated_cost"] = wire(cost(usage, tariff))
                    fields["price_table_version"] = tariff.price_table_version
        # unknown billing is pending, never zero
        if "reported_cost" not in fields and "estimated_cost" not in fields:
            finality = "pending"
        return UsageSettle(finality=finality, **fields)

    def _validate(
        self,
        ctx: RunContext,
        role: str,
        invocation: str,
        call: ModelRequest,
        result: ModelResult,
    ) -> RoleOutput:
        """ValueError when the reply is not an acceptable output for this role."""
        reply = result.parsed
        if reply is None:
            raise ValueError("the reply is not a JSON object")
        display = reply.get("display")
        if isinstance(display, dict):
            allowed = role_kinds(role)
            if display.get("kind") not in allowed:
                raise ValueError(f"display.kind must be one of {', '.join(allowed)}")
            bar, last = display.get("bar"), self._last_bar(ctx)
            if isinstance(bar, int) and not isinstance(bar, bool) and bar > last:
                raise ValueError(f"display.bar must be between 0 and {last}")
        output = RoleOutput.model_validate(
            {
                "schema_version": 1,
                "role": role,
                "run_id": str(ctx.run_id),
                "logical_invocation": invocation,
                **{k: reply[k] for k in ("summary", "display", "output") if k in reply},
            }
        )
        body = output.output
        if body.kind != role:
            raise ValueError(f"output.kind must be {role}")
        unpinned = [i for i in cited_ids(body) if i not in ctx.snapshot.evidence_refs]
        if unpinned:
            raise ValueError(f"evidence ids not pinned in the snapshot: {', '.join(unpinned)}")
        tools = call.tool_results
        if (
            isinstance(body, SelectorOutput)
            and tools.get("score", body.ranking_id) != body.ranking_id
        ):
            raise ValueError(f"ranking_id must be {tools['score']}")
        if (
            isinstance(body, PlannerOutput)
            and tools.get("size_preview", body.sizing_id) != body.sizing_id
        ):
            raise ValueError(f"sizing_id must be {tools['size_preview']}")
        if (
            isinstance(body, ChallengeOutput)
            and body.scenario_id is not None
            and tools.get("scenario", body.scenario_id) != body.scenario_id
        ):
            raise ValueError(f"scenario_id must be {tools['scenario']}")
        return output


def replace_text(text: str) -> str:
    return text or "(empty)"


def _repair_messages(base: list[dict], reply: str, problem: str) -> list[dict]:
    return [
        *base,
        {"role": "assistant", "content": replace_text(reply)},
        {
            "role": "user",
            "content": f"That reply failed validation: {problem}\n"
            "Return only the corrected JSON object.",
        },
    ]


def _describe(error: ValueError) -> str:
    if isinstance(error, ValidationError):
        return "; ".join(
            f"{'.'.join(str(p) for p in e['loc'])}: {e['msg']}" for e in error.errors()[:5]
        )
    return str(error)


def _spend_refusal(error: ApiError) -> Exception:
    """The usage endpoints refuse spend; anything else is a fault for the job to retry."""
    if error.code == "BUDGET_EXHAUSTED":
        return Abstain("BUDGET_EXHAUSTED", "budget exhausted")
    # a revoked profile or disabled provider (409), or a forbidden route (403)
    if error.code in ("PROFILE_REVOKED", "FORBIDDEN"):
        return Abstain("PROFILE_REVOKED", "model profile revoked")
    return error
