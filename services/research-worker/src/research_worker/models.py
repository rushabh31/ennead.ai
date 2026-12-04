"""Pydantic mirrors of the contracts (frozen after Wave 0).

Sources: contracts/schemas/*.json and contracts/openapi/internal.v1.yaml. Unknown fields are
rejected. Decimals are accepted as contract decimal strings (or ``Decimal``), never floats, and
serialise to strings. Serialise with ``model_dump(mode="json", by_alias=True)``.
"""

import re
from datetime import datetime
from decimal import Decimal
from typing import Annotated, Any, Literal
from uuid import UUID

from pydantic import BaseModel, BeforeValidator, ConfigDict, Field, PlainSerializer, WithJsonSchema

_DECIMAL = re.compile(r"-?(0|[1-9][0-9]{0,15})(\.[0-9]{1,8})?")


def _parse_decimal(value: object) -> Decimal:
    if isinstance(value, Decimal) and value.is_finite():
        return value
    if isinstance(value, str) and _DECIMAL.fullmatch(value):
        return Decimal(value)
    raise ValueError("expected a decimal string such as '2003.00'")


# A model told only "string" wrote a JSON number (found on the real Groq API, G5): the schema
# sent to a provider names the pattern and says the value is quoted.
DecimalStr = Annotated[
    Decimal,
    BeforeValidator(_parse_decimal),
    PlainSerializer(lambda d: format(d, "f"), return_type=str, when_used="json"),
    WithJsonSchema(
        {
            "type": "string",
            "pattern": r"^-?(0|[1-9][0-9]{0,15})(\.[0-9]{1,8})?$",
            "description": 'a decimal number written as a quoted string, such as "2003.00"',
        }
    ),
]


def _absent(value: object) -> bool:
    return value is None


# An optional property that is omitted (not null) when unset.
def _omittable() -> Any:
    return Field(default=None, exclude_if=_absent)


class Model(BaseModel):
    model_config = ConfigDict(extra="forbid", protected_namespaces=())


type Environment = Literal["paper", "live"]
type Currency = Literal["USD"]
type RoleKey = Literal[
    "coordinator",
    "news_analyst",
    "technical_analyst",
    "quant_researcher",
    "strategy_selector",
    "challenger",
    "portfolio_planner",
    "position_monitor",
    "outcome_reviewer",
]
type TapeKind = Literal[
    "Observe",
    "Decision",
    "Order",
    "Buy",
    "Sell",
    "Gate",
    "Review",
    "Plan",
    "Dissent",
    "Asked",
    "Answered",
]
type RunStatus = Literal[
    "Researching",
    "Review ready",
    "Accepted",
    "Partial fill",
    "Open",
    "Exiting",
    "Closed",
    "Declined",
    "Abstained",
]
type RunVariant = Literal["baseline", "news_analyst", "full_team"]
type FixtureId = Literal["earnings-session", "wide-spread-session", "earnings-session-t2"]
type Authority = Literal["review", "auto_paper", "research_only"]
type DecisionAuthority = Literal["approval_required", "mandate_authorized", "research_only"]
type Finality = Literal["final", "pending", "failed_unbilled"]
type ToolName = Literal[
    "snapshot.read",
    "run.plan",
    "news.read",
    "source.resolve",
    "features.read",
    "quotes.read",
    "scenario.evaluate",
    "model.read",
    "strategy.read",
    "scores.read",
    "evidence.read",
    "risk.preview",
    "account.read",
    "position.read",
    "exits.read",
    "ledger.read",
    "usage.read",
]
type EventType = Literal[
    "run.created",
    "snapshot.pinned",
    "evidence.verified",
    "features.checked",
    "payoff.estimated",
    "strategy.selected",
    "stress.tested",
    "challenge.raised",
    "proposal.created",
    "run.abstained",
    "approval.requested",
    "approval.granted",
    "approval.declined",
    "approval.rejected",
    "approval.expired",
    "risk.reserved",
    "risk.rejected",
    "order.submitted",
    "order.acknowledged",
    "order.rejected",
    "order.unknown",
    "order.cancel_requested",
    "order.canceled",
    "fill.booked",
    "fill.duplicate",
    "fill.conflict",
    "protection.updated",
    "protection.uncovered",
    "position.opened",
    "position.reviewed",
    "exit.triggered",
    "position.closed",
    "receipt.published",
    "usage.recorded",
    "budget.exhausted",
    "invalidation.opened",
    "pause.applied",
    "pause.released",
    "flatten.planned",
    "reconciliation.break",
    "writer.fenced",
    "clock.changed",
    "break.dispositioned",
    "entry.skipped",
    "operator.command",
]


# --- role outputs (role-outputs.v1.json) ---------------------------------------------------


class WorkItem(BaseModel):
    # The schema allows extra keys on work items.
    model_config = ConfigDict(extra="forbid")
    role: RoleKey
    evidence_types: list[str]
    depends_on: list[str]


class CoordinatorOutput(Model):
    kind: Literal["coordinator"]
    work_plan: list[WorkItem]
    required_roles: list[RoleKey]
    deadline_ms: int = Field(ge=1)


class NewsFinding(Model):
    kind: Literal["news_analyst"]
    claim: str
    novelty: Literal["new_information", "already_known", "commentary", "ambiguous"]
    evidence_ids: list[str] = Field(
        min_length=1,
        description="evidence refs copied exactly from the ref attribute of the evidence"
        ' blocks, such as "E-901@1"',
    )
    observed_at: datetime
    contradiction_ids: list[str] = Field(
        description="evidence refs (exactly as shown) that contradict the claim; may be empty"
    )
    missing_inputs: list[str]


class TechnicalFinding(Model):
    kind: Literal["technical_analyst"]
    computation_ids: list[str] = Field(
        min_length=1,
        description="ids of the feature computations you used; copy them from the tool results"
        " or the snapshot features, or use a short placeholder id when none is shown",
    )
    horizon: str = Field(description='how long the view holds, such as "intraday"')
    invalidation_level: DecimalStr = Field(
        description="the price at which the view is wrong, as a quoted decimal string"
    )
    spread_ok: bool = Field(description="true when the quoted spread is acceptable")


class QuantFinding(Model):
    kind: Literal["quant_researcher"]
    scenario_ids: list[str] = Field(min_length=1)
    sample_support: int = Field(ge=0)
    calibration_ok: bool
    cost_sensitivity_note: str


class Exclusion(Model):
    instrument_id: str
    strategy_version: str
    code: str


class SelectorOutput(Model):
    kind: Literal["strategy_selector"]
    ranking_id: str
    selected: str | None
    exclusions: list[Exclusion]


class Objection(Model):
    type: Literal["stale_data", "weak_sample", "regime_break", "correlated_exposure", "gap_risk"]
    claim: str
    evidence_ids: list[str] = Field(
        description="evidence refs copied exactly from the ref attribute of the evidence blocks"
    )


class ChallengeOutput(Model):
    kind: Literal["challenger"]
    objections: list[Objection]
    severity: Literal["none", "minor", "material", "hard"]
    requests_evidence: bool
    scenario_id: str | None = _omittable()


class PlannerOutput(Model):
    kind: Literal["portfolio_planner"]
    sizing_id: str = Field(description="the sizing id returned by the size_preview tool result")
    explanation: str
    citations: list[str] = Field(
        min_length=1,
        description="evidence refs copied exactly from the ref attribute of the evidence"
        ' blocks shown to you, such as "E-901@1"; never an id you made up',
    )


class MonitorOutput(Model):
    kind: Literal["position_monitor"]
    explanation: str
    requested_action: Literal["none", "tighten_protection", "exit_review"]


class ReviewOutput(Model):
    kind: Literal["outcome_reviewer"]
    cause_hypotheses: list[str]
    forecast_error_note: str
    research_ticket: str | None


type RoleOutputBody = Annotated[
    CoordinatorOutput
    | NewsFinding
    | TechnicalFinding
    | QuantFinding
    | SelectorOutput
    | ChallengeOutput
    | PlannerOutput
    | MonitorOutput
    | ReviewOutput,
    Field(discriminator="kind"),
]


class RoleDisplay(Model):
    # 0..23 on a fixture clock; 0..389 (session minute) on a Market run's wall clock.
    bar: int = Field(ge=0, le=389)
    # role-outputs.v1 `display.kind`: the kinds a role may store. The projected transcript
    # (`TapeDisplay`) keeps every `TapeKind`.
    kind: Literal["Observe", "Decision", "Review"]
    title: str
    detail: str
    tape: bool = True


class RoleOutput(Model):
    schema_version: Literal[1]
    role: RoleKey
    run_id: UUID
    logical_invocation: str
    summary: str = Field(max_length=400)
    display: RoleDisplay
    output: RoleOutputBody


# --- proposal (proposal.v1.json) -------------------------------------------------------------


class ProtectiveStop(Model):
    trigger: DecimalStr
    order_type: Literal["stop"]
    native_required: bool


class ScaleOut(Model):
    trigger_close_gte: DecimalStr
    quantity: int = Field(ge=1)


class TrailingExit(Model):
    after_scale_out: bool
    trigger_close_lte: DecimalStr


class FinalTarget(Model):
    """Target 2: after the scale-out, sell the remainder on the first close >= the trigger."""

    trigger_close_gte: DecimalStr


class ExitPolicy(Model):
    protective_stop: ProtectiveStop
    scale_out: ScaleOut
    trailing_exit: TrailingExit
    review_after_entry_bars: int = Field(ge=0)
    # A Market run's resolved time stop is a session minute (at most the close bar, 389).
    time_stop_bar: int = Field(ge=0, le=389)
    # Omitted (not null) when absent, so a policy without Target 2 digests as before in Rust.
    final_target: FinalTarget | None = _omittable()
    # Overnight-paper design 5: sessions after the entry session; omitted on every intraday policy.
    time_stop_session: int | None = Field(default=None, exclude_if=_absent, ge=1, le=10)


class RunnerUp(Model):
    strategy_version: str
    instrument_id: str
    score_bp: DecimalStr


class Proposal(Model):
    schema_version: Literal[1]
    run_id: UUID
    account_id: UUID
    environment: Environment
    mandate_id: UUID
    mandate_revision: int = Field(ge=1)
    policy_digest: str
    instrument_id: str
    symbol: str
    side: Literal["buy"]
    order_type: Literal["limit"]
    quantity: int = Field(ge=1)
    limit_price: DecimalStr
    stop_trigger: DecimalStr
    fee_reserve: DecimalStr
    cash_reservation: DecimalStr
    planned_loss: DecimalStr
    stress_exit_price: DecimalStr
    stress_loss: DecimalStr
    expected_model_cost: DecimalStr
    currency: Currency
    strategy_version: str
    strategy_digest: str
    snapshot_id: str
    snapshot_digest: str
    score_bp: DecimalStr
    runner_up: RunnerUp | None
    evidence_refs: list[str] = Field(min_length=1)
    decided_at: datetime
    expires_at: datetime
    exit_policy: ExitPolicy
    variant: RunVariant


# --- trace (event-envelope.v1.json) ----------------------------------------------------------


class TapeDisplay(Model):
    # 0..23 on a fixture clock; 0..389 (session minute) on a Market run's wall clock.
    bar: int = Field(ge=0, le=389)
    role: int = Field(ge=-2, le=8)
    kind: TapeKind
    title: str
    detail: str
    qty: int
    price: DecimalStr


class EventEnvelope(Model):
    schema_version: Literal[1]
    event_id: UUID
    type: EventType
    seq: int = Field(ge=1)
    tenant_id: UUID
    account_id: UUID
    run_id: UUID
    decision_id: UUID | None = None
    environment: Environment
    parent_event_ids: list[str]
    correlation_id: UUID
    causation_id: UUID | None = None
    producer: str
    occurred_at: datetime
    recorded_at: datetime
    strategy_version: str | None = None
    evidence_refs: list[str]
    summary: str = Field(max_length=400)
    payload: dict[str, Any]
    display: TapeDisplay | None = None
    tape: bool


# --- model profile (model-profile.v1.json) ---------------------------------------------------


class Reasoning(Model):
    kind: Literal["effort", "adaptive", "tokens", "toggle", "none"]
    value: str


class Limits(Model):
    max_output_tokens: int
    timeout_ms: int
    max_attempts: int = Field(ge=1)
    context_tokens: int


class Budget(Model):
    currency: Currency
    max_call: DecimalStr
    max_day: DecimalStr


type ProviderType = Literal[
    "openai", "anthropic", "google", "openrouter", "ollama", "groq", "custom"
]


class FallbackRoute(BaseModel):
    model_config = ConfigDict(extra="forbid", protected_namespaces=())
    provider_id: UUID
    model_ref: str
    endpoint: str | None = _omittable()
    provider_type: ProviderType | None = _omittable()


class Harness(Model):
    research_rounds: int
    retry_limit: int
    memory_scope: str


class ModelProfile(Model):
    role: RoleKey
    environment: Environment
    profile_id: str
    revision: int
    provider: Literal["openai", "anthropic", "google", "openrouter", "ollama", "groq", "custom"]
    provider_id: UUID
    credential_method: Literal["fixture", "session", "vault", "none"] | None = _omittable()
    endpoint: str | None = _omittable()
    model_ref: str
    reasoning: Reasoning
    limits: Limits
    budget: Budget
    tools: list[ToolName]
    prompt_ref: str
    prompt_body: str
    secret_ref: str | None
    fallback_routes: list[FallbackRoute]
    harness: Harness


# --- internal.v1 -----------------------------------------------------------------------------


class StrategyRef(Model):
    id: str | None = _omittable()
    digest: str | None = _omittable()


class SnapshotManifest(Model):
    snapshot_id: str
    session_id: str
    as_of: datetime
    digest: str
    evidence_refs: list[str]
    security_master_rev: str
    calendar_rev: str
    feature_versions: list[str]
    strategy_versions: list[StrategyRef]


class RunMandate(Model):
    mandate_id: UUID
    revision: int
    name: str
    authority: Authority
    policy_digest: str
    capital: DecimalStr
    planned_loss: DecimalStr
    stress_limit: DecimalStr
    daily_model_budget: DecimalStr
    strategy_version_ids: list[str]
    max_spread_bp: DecimalStr
    per_run_model_cap: DecimalStr
    per_call_model_cap: DecimalStr


class RunClockRef(Model):
    session_start: datetime
    bar: int
    clock_kind: str


class RunContext(Model):
    run_id: UUID
    display_id: str
    tenant_id: UUID
    account_id: UUID
    environment: Environment
    variant: RunVariant
    # None for a Market run (FIX-MKT2): it has no fixture session.
    fixture: FixtureId | None
    seed: int
    graph_revision: str
    required_roles: list[RoleKey]
    mandate: RunMandate
    snapshot: SnapshotManifest
    profiles: list[ModelProfile]
    budgets: dict[str, DecimalStr]
    clock: RunClockRef
    decision: dict[str, Any] | None = _omittable()
    position: dict[str, Any] | None = _omittable()
    exit_policy: ExitPolicy | None = _omittable()
    decision_ttl_s: int | None = Field(default=None, ge=1, exclude_if=_absent)
    # FIX-MKT2: a Market run's source and real symbol (absent for fixture runs). Its News
    # analyst reads vendor news through `GET /internal/v1/market/news`, never fixture evidence.
    run_source: Literal["fixture", "market"] | None = _omittable()
    market_symbol: str | None = _omittable()

    @property
    def is_market(self) -> bool:
        return self.run_source == "market" and bool(self.market_symbol)


# Fix wave (internal.v1): node results, credentials, usage reconciliation, model checks, audit.


class NodeResult(Model):
    node_id: str
    logical_invocation: str
    attempt: int = Field(ge=1)
    status: Literal["accepted", "rejected", "expired"]
    result_ref: dict[str, Any]
    actual_cost_usd: DecimalStr | None


class ProviderCredential(Model):
    provider_type: str
    endpoint: str
    method: Literal["session", "vault", "fixture", "none"]
    key: str | None = Field(default=None, repr=False, exclude_if=_absent)


class PendingUsageAttempt(Model):
    attempt_id: UUID
    run_id: UUID
    provider_type: str
    provider_request_id: str | None
    reserved_usd: DecimalStr
    # When the provider request was sent: the reconciler's grace period counts from here.
    requested_at: datetime | None = _omittable()
    # "upper_bound": already settled at the reserved worst case; listed only so that a late
    # provider record can still correct it.
    cost_basis: Literal["upper_bound"] | None = _omittable()


class UsageReconcile(Model):
    finality: Literal["final", "failed"]
    cost_usd: DecimalStr
    provider_request_id: str | None


class SettledAttempt(Model):
    attempt_id: str
    finality: str
    cost: str | None


class ModelCheckJob(Model):
    check_id: UUID


class ModelCheckProvider(Model):
    id: UUID
    type: ProviderType
    endpoint: str


class ModelCheckJobDetail(Model):
    check_id: UUID
    kind: Literal["provider_probe", "profile_test"]
    status: Literal["queued", "passed", "failed"]
    provider: ModelCheckProvider
    model: str | None
    profile: ModelProfile | None
    spend_limit: DecimalStr


class ModelCheckResult(Model):
    passed: bool
    detail: dict[str, Any]
    cost_usd: DecimalStr
    usage_attempt_ids: list[UUID]


class ToolCall(Model):
    tool: str
    result_id: str | None = _omittable()
    latency_ms: int | None = Field(default=None, ge=0, exclude_if=_absent)


class EvidenceCitation(Model):
    ref: str
    publisher: str | None = _omittable()
    observed_at: datetime | None = _omittable()


class EvidenceItem(Model):
    ref: str
    evidence_id: str
    revision: int
    source_version_id: str | None = _omittable()
    document_id: str
    publisher: str
    published_at: datetime
    known_at: datetime
    instrument_id: str | None
    headline: str
    syndicated_of: str | None
    category: Literal["issuer_release", "syndication", "commentary"]
    trusted: Literal[False]
    rights_tag: str
    payload: dict[str, Any] | None = _omittable()


class FeatureValue(Model):
    computation_id: str
    name: Literal[
        "spread_bp",
        "dollar_volume",
        "atr",
        "volatility",
        "trend_slope",
        "relative_strength",
        "event_surprise",
    ]
    value: DecimalStr
    unit: str


class FeatureSet(Model):
    snapshot_id: str
    instrument_id: str
    feature_version: str
    window_end: datetime
    lookback_bars: int
    warmup_ok: bool
    quality_flags: list[str]
    values: list[FeatureValue]


class RankedPair(Model):
    instrument_id: str
    strategy_version: str
    score_bp: str | None
    state: str
    rejection_code: str | None
    lower_bound: str | None
    es95: str | None
    ev_net: str | None


class SelectedPair(Model):
    instrument_id: str | None = _omittable()
    strategy_version: str | None = _omittable()
    score_bp: str | None = _omittable()


class StrongestRejection(Model):
    code: str | None = _omittable()
    next_reevaluation: str | None = _omittable()


class Ranking(Model):
    ranking_id: str
    scorer_version: str
    pairs: list[RankedPair]
    selected: SelectedPair | None
    runner_up: dict[str, Any] | None
    strongest_rejection: StrongestRejection | None


class SizingComponents(Model):
    cash_max: int | None = _omittable()
    loss_max: int | None = _omittable()
    liquidity_max: int | None = _omittable()
    exposure_max: int | None = _omittable()


class SizingResult(Model):
    sizing_id: str
    quantity: int
    limit_price: DecimalStr
    stop_trigger: DecimalStr
    fee_reserve: DecimalStr
    cash_reservation: DecimalStr
    planned_loss_at_stop: DecimalStr
    stress_exit_price: DecimalStr
    stress_loss: DecimalStr
    expected_model_cost: DecimalStr
    binding: Literal["cash", "planned_loss", "liquidity", "exposure", "ceiling", "stress"]
    components: SizingComponents
    gate_message: str | None


class UsageAttemptStart(Model):
    reservation_id: UUID
    run_id: UUID
    role: RoleKey
    logical_invocation: str
    attempt_no: int
    provider_type: str
    route: str
    requested_model: str
    profile_id: str
    profile_revision: int
    prompt_digest: str
    context_digest: str
    included_source_ids: list[str]
    excluded_source_ids: list[str]
    requested_at: datetime
    is_fixture: bool


class NormalizedUsagePayload(Model):
    uncached_input: int | None = _omittable()
    cached_input: int | None = _omittable()
    cache_write: int | None = _omittable()
    output: int | None = _omittable()
    reasoning: int | None = _omittable()
    reasoning_billing: Literal["subset", "separate", "none"] | None = _omittable()


class UsageSettle(Model):
    finality: Finality
    provider_request_id: str | None = _omittable()
    resolved_model: str | None = _omittable()
    raw_usage: dict[str, Any] | None
    normalized: NormalizedUsagePayload | None = _omittable()
    tool_charges: DecimalStr | None = _omittable()
    estimated_cost: DecimalStr | None = _omittable()
    reported_cost: DecimalStr | None = _omittable()
    price_table_version: str | None = _omittable()
    pricing_sku: str | None = _omittable()
    observed_latency_ms: int | None = _omittable()
    # "upper_bound" with finality "final": the billing of a pending attempt cannot be learned, so
    # the desk settles it at its reserved max_cost (the amount is the desk's, never the worker's).
    cost_basis: Literal["upper_bound"] | None = _omittable()


class ProposalOutcome(Model):
    decision_id: UUID
    proposal_digest: str
    authority: DecisionAuthority
    status: str
    expires_at: datetime
    run_status: RunStatus
    gate_message: str | None = _omittable()
