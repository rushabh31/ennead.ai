//! Owner: task B2.
//! Decisions: proposal submission, abstention, decision reads, decline and requote.
use crate::admission::{self, ApproveInput};
use crate::idempotency::{self, Lookup};
use crate::research::{self, MandateState, ResearchData};
use crate::risk_decision::RiskDecisionRow;
use crate::trace::{self, NewEvent};
use crate::tx::{self, Tx};
use crate::{activity, connections, limits, settlement, StorageError};
use chrono::{DateTime, Duration, SubsecRound, Utc};
use domain::digest::canonical_digest;
use domain::enums::{Authority, Environment, FixtureId, GateCode, RunStatus, RunVariant, TapeKind};
use domain::error::{ApiError, DomainError, ErrorCode, RetryClass, Violation};
use domain::events::{EventType, TapeDisplay};
use domain::fixture::SessionFixture;
use domain::ids::{AccountId, DecisionId, IntentId, MandateId, RunId, TenantId, UserId};
use domain::live::RunSource;
use domain::money::{fmt2, serde_money2, usd};
use domain::policy::MandatePolicy;
use domain::proposal::{ExitPolicy, Proposal};
use domain::time::{bar_time, Clock};
use execution::{protective_stop, StopSupport};
use futures::FutureExt;
use rust_decimal::Decimal;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::ops::Deref;
use std::path::Path;
use std::sync::Arc;
use strategy::StrategyManifest;
use uuid::Uuid;

domain::string_enum!(DecisionStatus {
    PendingApproval => "pending_approval", Approved => "approved", AutoAuthorized => "auto_authorized",
    Declined => "declined", Expired => "expired", Superseded => "superseded", Rejected => "rejected",
});

domain::string_enum!(DecisionAuthority {
    ApprovalRequired => "approval_required", MandateAuthorized => "mandate_authorized",
    ResearchOnly => "research_only",
});

domain::string_enum!(DispositionKind {
    Approved => "approved", Declined => "declined", AutoAuthorized => "auto_authorized",
});

/// OpenAPI `Decision`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionDto {
    pub decision_id: DecisionId,
    pub run_id: RunId,
    pub status: DecisionStatus,
    pub authority: DecisionAuthority,
    pub proposal: Proposal,
    pub proposal_digest: String,
    pub expires_at: DateTime<Utc>,
    pub gate_message: Option<String>,
    pub review: ReviewDto,
    /// Ennead_8: the user's plan change stored on approval; `None` when none (omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amendment: Option<AmendmentDto>,
    /// Ennead_8: the terms in force (the proposal's unless amended). Always set by the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective: Option<EffectiveDto>,
}

/// Ennead_8 (A §4.2): one `desk.decision_amendment` row as the API shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AmendmentDto {
    #[serde(with = "serde_money2")]
    pub stop_trigger: Decimal,
    #[serde(with = "serde_money2::option")]
    pub target2: Option<Decimal>,
    #[serde(with = "serde_money2")]
    pub planned_loss: Decimal,
    #[serde(with = "serde_money2")]
    pub stress_exit_price: Decimal,
    #[serde(with = "serde_money2")]
    pub stress_loss: Decimal,
    pub terms_digest: String,
    pub amended_at: DateTime<Utc>,
}

/// Ennead_8 (A §4.2, §5.3): the terms in force for a decision, `effective_terms`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EffectiveDto {
    #[serde(with = "serde_money2")]
    pub stop_trigger: Decimal,
    #[serde(with = "serde_money2::option")]
    pub target2: Option<Decimal>,
    #[serde(with = "serde_money2")]
    pub planned_loss: Decimal,
    #[serde(with = "serde_money2")]
    pub stress_exit_price: Decimal,
    #[serde(with = "serde_money2")]
    pub stress_loss: Decimal,
}

/// The terms in force: the proposal's, with an amendment's levels and losses in place.
pub type EffectiveTerms = EffectiveDto;

impl EffectiveDto {
    pub(crate) fn of(p: &Proposal, a: Option<&AmendmentDto>) -> Self {
        match a {
            Some(a) => Self {
                stop_trigger: a.stop_trigger,
                target2: a.target2,
                planned_loss: a.planned_loss,
                stress_exit_price: a.stress_exit_price,
                stress_loss: a.stress_loss,
            },
            None => Self {
                stop_trigger: p.stop_trigger,
                target2: p
                    .exit_policy
                    .final_target
                    .as_ref()
                    .map(|f| f.trigger_close_gte),
                planned_loss: p.planned_loss,
                stress_exit_price: p.stress_exit_price,
                stress_loss: p.stress_loss,
            },
        }
    }

    /// The proposal with these terms in place (stop, losses, stress exit, the exit policy's stop
    /// and final target). The digest-bound original is never changed: this is a working copy.
    pub(crate) fn apply(&self, p: &Proposal) -> Proposal {
        let mut out = p.clone();
        out.stop_trigger = self.stop_trigger;
        out.planned_loss = self.planned_loss;
        out.stress_exit_price = self.stress_exit_price;
        out.stress_loss = self.stress_loss;
        out.exit_policy.protective_stop.trigger = self.stop_trigger;
        if let (Some(ft), Some(t2)) = (out.exit_policy.final_target.as_mut(), self.target2) {
            ft.trigger_close_gte = t2;
        }
        out
    }
}

/// The amendment of a decision, if any (A §5.3).
pub(crate) async fn amendment(
    tx: &mut Tx<'_>,
    decision: DecisionId,
) -> Result<Option<AmendmentDto>, StorageError> {
    type Row = (
        Decimal,
        Option<Decimal>,
        Decimal,
        Decimal,
        Decimal,
        String,
        DateTime<Utc>,
    );
    let row: Option<Row> = sqlx::query_as(
        "SELECT stop_trigger, target2, planned_loss, stress_exit_price, stress_loss, terms_digest,
                created_at
           FROM desk.decision_amendment
          WHERE tenant_id = desk.current_tenant() AND decision_id = $1",
    )
    .bind(decision.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(|r| AmendmentDto {
        stop_trigger: r.0,
        target2: r.1,
        planned_loss: r.2,
        stress_exit_price: r.3,
        stress_loss: r.4,
        terms_digest: r.5,
        amended_at: r.6,
    }))
}

/// `decisions::effective_terms` (A §5.3): the single accessor of a decision's terms in force.
pub(crate) async fn effective_terms(
    tx: &mut Tx<'_>,
    d: &DecisionRow,
) -> Result<EffectiveTerms, StorageError> {
    let a = amendment(tx, d.decision_id).await?;
    Ok(EffectiveDto::of(&d.proposal, a.as_ref()))
}

/// A stored proposal document with the decision's amendment applied (for readers that work on
/// the JSON: dispatch, settlement, positions). Unchanged without an amendment or a decision.
pub(crate) async fn effective_proposal_json(
    tx: &mut Tx<'_>,
    decision: Option<Uuid>,
    mut proposal: Value,
) -> Result<Value, StorageError> {
    let Some(id) = decision else {
        return Ok(proposal);
    };
    let Some(a) = amendment(tx, DecisionId::from_uuid(id)).await? else {
        return Ok(proposal);
    };
    if let Some(o) = proposal.as_object_mut() {
        o.insert("stop_trigger".into(), json!(fmt2(a.stop_trigger)));
        o.insert("planned_loss".into(), json!(fmt2(a.planned_loss)));
        o.insert("stress_exit_price".into(), json!(fmt2(a.stress_exit_price)));
        o.insert("stress_loss".into(), json!(fmt2(a.stress_loss)));
    }
    if let Some(policy) = proposal.get_mut("exit_policy") {
        apply_to_policy_json(policy, &a);
    }
    Ok(proposal)
}

/// An exit policy document with the amendment's stop and final target in place.
pub(crate) fn apply_to_policy_json(policy: &mut Value, a: &AmendmentDto) {
    if let Some(stop) = policy
        .get_mut("protective_stop")
        .and_then(Value::as_object_mut)
    {
        stop.insert("trigger".into(), json!(fmt2(a.stop_trigger)));
    }
    if let (Some(ft), Some(t2)) = (
        policy
            .get_mut("final_target")
            .and_then(Value::as_object_mut),
        a.target2,
    ) {
        ft.insert("trigger_close_gte".into(), json!(fmt2(t2)));
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewDto {
    pub headline: String,
    pub mandate_name: String,
    #[serde(with = "serde_money2")]
    pub cash_reservation: Decimal,
    #[serde(with = "serde_money2")]
    pub planned_loss_allowance: Decimal,
    #[serde(with = "serde_money2")]
    pub stop_trigger: Decimal,
    #[serde(with = "serde_money2")]
    pub modeled_gap_loss: Decimal,
    #[serde(with = "serde_money2")]
    pub expected_model_cost: Decimal,
}

/// OpenAPI `Disposition`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DispositionDto {
    pub decision_id: DecisionId,
    pub disposition: DispositionKind,
    pub run_status: RunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent_id: Option<IntentId>,
    pub replayed: bool,
}

/// internal.v1 `ProposalOutcome`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProposalOutcomeDto {
    pub decision_id: DecisionId,
    pub proposal_digest: String,
    pub authority: DecisionAuthority,
    pub status: DecisionStatus,
    pub expires_at: DateTime<Utc>,
    pub run_status: RunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_message: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SubmitContext {
    pub sizing_id: Option<String>,
    pub ranking_id: Option<String>,
    pub authority_override: Option<Authority>,
}

#[derive(Debug, Clone, Copy)]
pub struct PrincipalCtx {
    pub tenant: TenantId,
    pub user: Option<UserId>,
}

const DECLINED_REASON: &str = "User declined the proposal. No order was submitted.";
const NATIVE_PROTECTION_MESSAGE: &str = "Broker lacks required native protection.";

// ---------------------------------------------------------------------------------------------
// Shared by decisions, admission (T1) and orders.
// ---------------------------------------------------------------------------------------------

pub(crate) fn invalid(msg: impl Into<String>) -> StorageError {
    StorageError::Domain(DomainError::Invalid(msg.into()))
}

pub(crate) fn api(code: ErrorCode, message: impl Into<String>) -> StorageError {
    StorageError::Api(ApiError::new(code, message))
}

pub(crate) fn api_retry(
    code: ErrorCode,
    message: impl Into<String>,
    retry_class: RetryClass,
) -> StorageError {
    StorageError::Api(ApiError {
        retry_class,
        ..ApiError::new(code, message)
    })
}

pub(crate) fn live_disabled() -> StorageError {
    let gate = GateCode::LiveDisabled;
    StorageError::Api(ApiError {
        gate: Some(gate),
        ..ApiError::new(ErrorCode::LiveDisabled, gate.message(None, None))
    })
}

pub(crate) fn to_json<T: Serialize>(value: &T) -> Result<Value, StorageError> {
    serde_json::to_value(value).map_err(|e| invalid(e.to_string()))
}

/// The stored response of an earlier request with this key; a different request is a conflict.
pub(crate) async fn replay<T: DeserializeOwned>(
    tx: &mut Tx<'_>,
    scope: &str,
    key: &str,
    hash: &str,
) -> Result<Option<T>, StorageError> {
    match idempotency::lookup(tx, scope, key, hash).await? {
        Lookup::Miss => Ok(None),
        Lookup::Hit { body, .. } => serde_json::from_value(body)
            .map(Some)
            .map_err(|e| invalid(format!("stored response: {e}"))),
        Lookup::Conflict => Err(api(
            ErrorCode::IdempotencyConflict,
            "Idempotency-Key was already used with a different request.",
        )),
    }
}

#[derive(Debug, Clone)]
pub(crate) struct RunRow {
    pub run_id: RunId,
    pub display_id: String,
    pub account_id: AccountId,
    pub environment: Environment,
    pub mandate_id: MandateId,
    pub mandate_revision: i32,
    pub variant: RunVariant,
    /// `None` for a Market run (0015): it has no fixture session. See [`RunRow::session`].
    pub fixture: Option<FixtureId>,
    /// The symbol of a Market run (0015), else `None`.
    pub market_symbol: Option<String>,
    pub status: RunStatus,
    pub snapshot_id: Option<String>,
    pub evaluation: bool,
    pub simulated: bool,
    /// Persisted at run start (0014); anything unreadable reads as `Fixture`.
    pub run_source: RunSource,
    pub session_start: DateTime<Utc>,
    pub bar: u32,
    /// The cutoff of the run's proposal: nothing about a decision happens before it was made,
    /// however far a fast session clock had got when the proposal arrived.
    pub decided: Option<DateTime<Utc>>,
}

impl RunRow {
    /// The run clock: simulated session time for fixture runs, else the wall clock.
    pub fn now(&self) -> DateTime<Utc> {
        self.now_at(None)
    }

    /// [`RunRow::now`] with the caller's wall clock (an injected `Clock`) for wall-clock runs.
    pub fn now_at(&self, wall: Option<DateTime<Utc>>) -> DateTime<Utc> {
        if self.simulated {
            let at = bar_time(self.session_start, self.bar);
            self.decided.map_or(at, |decided| at.max(decided))
        } else {
            wall.unwrap_or_else(Utc::now)
        }
    }

    /// A Market run: labelled `market` and on the wall clock.
    pub fn is_market(&self) -> bool {
        self.run_source == RunSource::Market && self.fixture.is_none()
    }

    /// The fixture session of a fixture run. A Market run has none and is refused precisely.
    pub fn session(&self) -> Result<&'static SessionFixture, StorageError> {
        let fixture =
            research::require_fixture(self.fixture.map(|f| f.as_str().to_string()), self.run_id)?;
        settlement::session(&fixture)
    }
}

/// `market` only when the stored value says so; anything else (missing, unknown) is `Fixture`,
/// which the live gate refuses.
pub(crate) fn run_source_of(stored: Option<&str>) -> RunSource {
    match stored {
        Some("market") => RunSource::Market,
        _ => RunSource::Fixture,
    }
}

pub(crate) async fn load_run(tx: &mut Tx<'_>, run: RunId) -> Result<RunRow, StorageError> {
    let r = sqlx::query(
        "SELECT r.display_id, r.account_id, r.environment::text AS env, r.mandate_id,
                r.mandate_revision, r.variant, r.fixture, r.status, r.snapshot_id,
                r.evaluation_id IS NOT NULL AS evaluation, r.run_source, r.market_symbol,
                c.clock_kind, c.session_start, c.bar,
                (SELECT max((d.proposal->>'decided_at')::timestamptz) FROM desk.decision d
                  WHERE d.tenant_id = r.tenant_id AND d.run_id = r.run_id) AS decided
           FROM desk.workflow_run r
           JOIN desk.run_clock c ON c.tenant_id = r.tenant_id AND c.run_id = r.run_id
          WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("run"))?;
    Ok(RunRow {
        run_id: run,
        display_id: r.try_get("display_id")?,
        account_id: AccountId::from_uuid(r.try_get("account_id")?),
        environment: r.try_get::<String, _>("env")?.parse()?,
        mandate_id: MandateId::from_uuid(r.try_get("mandate_id")?),
        mandate_revision: r.try_get("mandate_revision")?,
        variant: r.try_get::<String, _>("variant")?.parse()?,
        fixture: r
            .try_get::<Option<String>, _>("fixture")?
            .map(|f| f.parse())
            .transpose()?,
        market_symbol: r.try_get("market_symbol")?,
        status: r.try_get::<String, _>("status")?.parse()?,
        snapshot_id: r.try_get("snapshot_id")?,
        evaluation: r.try_get("evaluation")?,
        simulated: r.try_get::<String, _>("clock_kind")? == "simulated",
        // `market` counts only on a wall-clock run: a label alone never opens live risk.
        run_source: match r.try_get::<String, _>("clock_kind")?.as_str() {
            "wall" => run_source_of(r.try_get::<String, _>("run_source").ok().as_deref()),
            _ => RunSource::Fixture,
        },
        session_start: r.try_get("session_start")?,
        bar: r.try_get::<i32, _>("bar")?.unsigned_abs(),
        decided: r.try_get("decided")?,
    })
}

/// Row locks of the account state, in the T1 order: account, mandate allocation, mandate.
pub(crate) async fn lock_admission(
    tx: &mut Tx<'_>,
    account: AccountId,
    mandate: MandateId,
) -> Result<(), StorageError> {
    for (sql, id) in [
        (
            "SELECT 1 FROM desk.account
              WHERE tenant_id = desk.current_tenant() AND account_id = $1 FOR UPDATE",
            account.as_uuid(),
        ),
        (
            "SELECT 1 FROM desk.mandate_allocation
              WHERE tenant_id = desk.current_tenant() AND mandate_id = $1 FOR UPDATE",
            mandate.as_uuid(),
        ),
        (
            "SELECT 1 FROM desk.mandate
              WHERE tenant_id = desk.current_tenant() AND mandate_id = $1 FOR UPDATE",
            mandate.as_uuid(),
        ),
    ] {
        sqlx::query(sql).bind(id).fetch_optional(&mut **tx).await?;
    }
    Ok(())
}

/// Locks the run clock and the run, then reads them.
pub(crate) async fn lock_run(tx: &mut Tx<'_>, run: RunId) -> Result<RunRow, StorageError> {
    for sql in [
        "SELECT 1 FROM desk.run_clock
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 FOR UPDATE",
        "SELECT 1 FROM desk.workflow_run
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 FOR UPDATE",
    ] {
        sqlx::query(sql)
            .bind(run.as_uuid())
            .fetch_optional(&mut **tx)
            .await?;
    }
    load_run(tx, run).await
}

#[derive(Debug, Clone)]
pub(crate) struct DecisionRow {
    pub decision_id: DecisionId,
    pub run_id: RunId,
    pub account_id: AccountId,
    pub environment: Environment,
    pub mandate_id: MandateId,
    pub mandate_revision: i32,
    pub proposal: Proposal,
    pub digest: String,
    pub authority: DecisionAuthority,
    pub status: DecisionStatus,
    pub expires_at: DateTime<Utc>,
    pub gate_message: Option<String>,
    /// When the desk accepted the proposal as a decision; `None` while it is being priced.
    pub priced_at: Option<DateTime<Utc>>,
}

pub(crate) async fn load_decision(
    tx: &mut Tx<'_>,
    id: DecisionId,
    lock: bool,
) -> Result<DecisionRow, StorageError> {
    // FOR UPDATE is not allowed in a read-only transaction, so locking is opt-in.
    if lock {
        sqlx::query(
            "SELECT 1 FROM desk.decision
              WHERE tenant_id = desk.current_tenant() AND decision_id = $1 FOR UPDATE",
        )
        .bind(id.as_uuid())
        .fetch_optional(&mut **tx)
        .await?;
    }
    let r = sqlx::query(
        "SELECT run_id, account_id, environment::text AS env, mandate_id, mandate_revision,
                proposal, proposal_digest, authority, status, expires_at, gate_message, created_at
           FROM desk.decision
          WHERE tenant_id = desk.current_tenant() AND decision_id = $1",
    )
    .bind(id.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("decision"))?;
    Ok(DecisionRow {
        decision_id: id,
        run_id: RunId::from_uuid(r.try_get("run_id")?),
        account_id: AccountId::from_uuid(r.try_get("account_id")?),
        environment: r.try_get::<String, _>("env")?.parse()?,
        mandate_id: MandateId::from_uuid(r.try_get("mandate_id")?),
        mandate_revision: r.try_get("mandate_revision")?,
        proposal: serde_json::from_value(r.try_get("proposal")?)
            .map_err(|e| invalid(format!("stored proposal: {e}")))?,
        digest: r.try_get("proposal_digest")?,
        authority: r.try_get::<String, _>("authority")?.parse()?,
        status: r.try_get::<String, _>("status")?.parse()?,
        expires_at: r.try_get("expires_at")?,
        gate_message: r.try_get("gate_message")?,
        priced_at: Some(r.try_get("created_at")?),
    })
}

/// Records the loss breakers of a decision's mandate in their own transaction. A refused entry
/// rolls its transaction back, and a breach seen there has to stay latched.
pub(crate) async fn record_loss_state(
    pool: &PgPool,
    tenant: TenantId,
    id: DecisionId,
) -> Result<(), StorageError> {
    tx::with_retry(pool, tenant, move |t| {
        async move {
            let d = load_decision(t, id, false).await?;
            let run = load_run(t, d.run_id).await?;
            let at = limits::as_of(t, d.mandate_id, run.now()).await?;
            limits::loss_state(t, d.mandate_id, at).await?;
            Ok(())
        }
        .boxed()
    })
    .await
}

pub(crate) async fn load_manifest(
    tx: &mut Tx<'_>,
    strategy_version: &str,
) -> Result<StrategyManifest, StorageError> {
    let manifest: Value = sqlx::query_scalar(
        "SELECT manifest FROM desk.strategy_version WHERE strategy_version_id = $1",
    )
    .bind(strategy_version)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("strategy version"))?;
    serde_json::from_value(manifest).map_err(|e| invalid(format!("strategy manifest: {e}")))
}

/// A mandate at its active revision, with what the policy gates read about the run and the
/// mandate's book. Dereferences to the plain state.
#[derive(Debug, Clone)]
pub(crate) struct CurrentMandate {
    state: MandateState,
    facts: PolicyFacts,
}

impl Deref for CurrentMandate {
    type Target = MandateState;

    fn deref(&self) -> &MandateState {
        &self.state
    }
}

#[derive(Debug, Clone)]
struct PolicyFacts {
    /// The run clock.
    now: DateTime<Utc>,
    /// Whether `now` is simulated session time.
    simulated: bool,
    /// The fixture session, or a Market run's own snapshot terms.
    source: FactsSource,
    loss: limits::LossState,
    orders_today: u32,
    /// (instrument_id, notional) of the mandate's open lots and working entries.
    book: Vec<(String, Decimal)>,
    /// #10: open plus pending notional of every mandate of the account (other runs).
    account_exposure: Decimal,
    /// The account's automatic guards (BE-GUARDS); all on without a row.
    guards: crate::guards::Guards,
    /// Market runs with the stale-data guard on: (symbol, live market data blocks an entry).
    market: Vec<(String, bool)>,
    /// Market runs: the newest ingested quote of each proposed symbol (R3-4: the terms are
    /// checked against where the market is now, not only against the run's snapshot).
    quotes: Vec<market::source::MarketQuote>,
    /// Overnight-paper design 6/8: read for a Market run whose snapshot holds overnight; `None`
    /// otherwise (an overnight proposal without them is refused: fails closed).
    overnight: Option<OvernightFacts>,
    /// The run itself (its own entries are left out of the sector exposure).
    run: RunId,
    /// Market runs: (instrument_id, account open plus pending notional in its sector) for the
    /// sector cap (`risk::sector`); an instrument missing here refuses (fails closed).
    sectors: Vec<(String, Decimal)>,
}

/// What an overnight entry needs from the venue and the corporate-action source.
#[derive(Debug, Clone)]
struct OvernightFacts {
    /// The account's gateway rests a native `gtc` stop (Alpaca paper; never the simulator).
    venue_holds: bool,
    /// `storage::corporate_actions::entry_gate` over the planned hold plus one session; a
    /// calendar too short to name that session refuses.
    corporate: Option<GateCode>,
}

/// Overnight-paper design 6: the venue rests a plain native stop good-till-cancelled. Only Alpaca
/// (paper) offers it today; the simulator and Robinhood do not.
pub(crate) fn venue_holds_overnight(c: &brokers::Capabilities) -> bool {
    c.native_stop && c.time_in_force.iter().any(|t| t == "gtc")
}

#[cfg(test)]
mod overnight_venue_tests {
    use super::venue_holds_overnight;
    use brokers::capabilities_for;
    use domain::enums::{Environment, GatewayKind};

    #[test]
    fn only_a_venue_with_a_native_gtc_stop_holds_overnight() {
        let holds = |g| venue_holds_overnight(&capabilities_for(g, Environment::Paper));
        assert!(holds(GatewayKind::AlpacaPaper));
        assert!(!holds(GatewayKind::Simulator));
        assert!(!holds(GatewayKind::RobinhoodMcp));
    }
}

/// [`OvernightFacts`] of a Market run that holds `hold` sessions (design 6, 8). Alpaca paper
/// overnight, `gtc` stops and corporate actions were never exercised against the real service.
async fn overnight_facts(
    tx: &mut Tx<'_>,
    row: &RunRow,
    symbol: &str,
    hold: u32,
) -> Result<OvernightFacts, StorageError> {
    let venue_holds =
        match connections::gateway_for_account(tx, row.account_id, row.environment).await {
            Ok(g) => {
                row.environment == Environment::Paper
                    && venue_holds_overnight(&brokers::capabilities_for(g, row.environment))
            }
            Err(StorageError::Api(_)) => false,
            Err(e) => return Err(e),
        };
    let (connection, today): (Option<Uuid>, chrono::NaiveDate) = sqlx::query_as(
        "SELECT market_connection_id, ($2::timestamptz AT TIME ZONE 'America/New_York')::date
           FROM desk.workflow_run WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(row.run_id.as_uuid())
    .bind(row.session_start)
    .fetch_one(&mut **tx)
    .await?;
    let Some(connection) = connection.map(domain::ids::ConnectionId::from_uuid) else {
        return Ok(OvernightFacts {
            venue_holds,
            corporate: Some(GateCode::CorporateAction),
        });
    };
    // The last allowed session of the hold plus one: the (hold + 1)th session after today.
    let ahead = crate::market_data::sessions_between(
        tx,
        connection,
        today + Duration::days(1),
        today + Duration::days(40),
    )
    .await?;
    let corporate = match ahead.get(hold as usize) {
        Some(through) => {
            crate::corporate_actions::entry_gate(tx, connection, symbol, today, through.date)
                .await?
        }
        None => Some(GateCode::CorporateAction),
    };
    Ok(OvernightFacts {
        venue_holds,
        corporate,
    })
}

/// Where the policy facts of a run's proposal come from.
#[derive(Debug, Clone)]
enum FactsSource {
    Fixture(&'static SessionFixture),
    Market(Box<crate::market_proposal::MarketTerms>),
}

/// Open lots at cost, and the unfilled part of every entry that may still fill, of other runs.
async fn mandate_book(
    tx: &mut Tx<'_>,
    account: AccountId,
    mandate: MandateId,
    run: RunId,
) -> Result<Vec<(String, Decimal)>, StorageError> {
    Ok(sqlx::query_as(
        "SELECT instrument_id, quantity_open * unit_cost_usd FROM desk.lot
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND mandate_id = $2
            AND quantity_open > 0
         UNION ALL
         SELECT instrument_id, (quantity - filled_qty) * COALESCE(limit_usd, stop_usd, 0)
           FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND mandate_id = $2
            AND kind = 'entry' AND run_id IS DISTINCT FROM $3 AND quantity > filled_qty
            AND state IN ('risk_accepted','ready','submitting','acknowledged','partially_filled',
                          'cancel_pending','replace_pending','submission_unknown')",
    )
    .bind(account.as_uuid())
    .bind(mandate.as_uuid())
    .bind(run.as_uuid())
    .fetch_all(&mut **tx)
    .await?)
}

/// Entry orders of other runs created on this run's trading day (America/New_York): the session
/// day for simulated runs, the wall-clock day of creation otherwise.
async fn entry_orders_today(tx: &mut Tx<'_>, run: &RunRow) -> Result<u32, StorageError> {
    let day = if run.simulated {
        run.session_start
    } else {
        run.now()
    };
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM desk.order_intent i
           LEFT JOIN desk.run_clock c ON c.tenant_id = i.tenant_id AND c.run_id = i.run_id
          WHERE i.tenant_id = desk.current_tenant() AND i.account_id = $1 AND i.mandate_id = $2
            AND i.kind = 'entry' AND i.run_id IS DISTINCT FROM $3
            AND COALESCE(c.clock_kind = 'simulated', false) = $4
            AND (CASE WHEN $4 THEN c.session_start ELSE i.created_at END
                   AT TIME ZONE 'America/New_York')::date
                = ($5::timestamptz AT TIME ZONE 'America/New_York')::date",
    )
    .bind(run.account_id.as_uuid())
    .bind(run.mandate_id.as_uuid())
    .bind(run.run_id.as_uuid())
    .bind(run.simulated)
    .bind(day)
    .fetch_one(&mut **tx)
    .await?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

/// A mandate at its active revision. `outstanding_order` also counts an admitted entry of another
/// run that the session driver has not yet shown as 'Accepted'.
pub(crate) async fn current_mandate(
    tx: &mut Tx<'_>,
    mandate: MandateId,
    run: RunId,
) -> Result<CurrentMandate, StorageError> {
    current_mandate_at(tx, mandate, run, None).await
}

/// [`current_mandate`] with the caller's wall clock for a wall-clock run.
pub(crate) async fn current_mandate_at(
    tx: &mut Tx<'_>,
    mandate: MandateId,
    run: RunId,
    wall: Option<DateTime<Utc>>,
) -> Result<CurrentMandate, StorageError> {
    let mut state = research::mandate_state(tx, mandate, None, Some(run)).await?;
    let working: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND mandate_id = $1 AND kind = 'entry'
            AND run_id IS DISTINCT FROM $2
            AND state IN ('risk_accepted','ready','submitting','acknowledged','partially_filled',
                          'cancel_pending','replace_pending','submission_unknown'))",
    )
    .bind(mandate.as_uuid())
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    state.outstanding_order |= working;
    let row = load_run(tx, run).await?;
    let now = row.now_at(wall);
    let loss_at = limits::as_of(tx, mandate, now).await?;
    let source = if row.is_market() {
        FactsSource::Market(Box::new(
            crate::market_proposal::snapshot(tx, run).await?.terms,
        ))
    } else {
        FactsSource::Fixture(row.session()?)
    };
    let overnight = match &source {
        FactsSource::Market(t) => match t.hold_sessions {
            Some(hold) => Some(overnight_facts(tx, &row, &t.symbol, hold).await?),
            None => None,
        },
        FactsSource::Fixture(_) => None,
    };
    let facts = PolicyFacts {
        now,
        simulated: row.simulated,
        source,
        loss: limits::loss_state(tx, mandate, loss_at).await?,
        orders_today: entry_orders_today(tx, &row).await?,
        book: mandate_book(tx, row.account_id, mandate, run).await?,
        account_exposure: limits::account_exposure(tx, row.account_id, run).await?,
        guards: crate::guards::current(tx, row.account_id).await?,
        market: Vec::new(),
        quotes: Vec::new(),
        overnight,
        run,
        sectors: Vec::new(),
    };
    let mut current = CurrentMandate { state, facts };
    // The symbols of the run's decisions; a proposal being submitted adds its own.
    let proposed: Vec<(String, String)> = sqlx::query_as(
        "SELECT DISTINCT proposal->>'instrument_id', proposal->>'symbol' FROM desk.decision
          WHERE tenant_id = desk.current_tenant() AND run_id = $1
            AND proposal->>'instrument_id' IS NOT NULL AND proposal->>'symbol' IS NOT NULL",
    )
    .bind(run.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    for (instrument, symbol) in proposed {
        current
            .market_data(tx, row.account_id, &instrument, &symbol)
            .await?;
    }
    Ok(current)
}

/// A Market run trades a real venue instrument on the wall clock; fixture instruments are `SYN:*`.
/// Sizing exempts only `SYN:` from the sector clamp (stricter than this gate), so nothing loosens.
fn market_run(simulated: bool, instrument: &str) -> bool {
    !simulated && !instrument.starts_with("SYN:")
}

impl CurrentMandate {
    /// The stale-data guard on a Market run (wall clock, real venue instrument) reads the live
    /// market data of `symbol` (`market_data::staleness`). Fixture runs keep the fixture quote
    /// age only.
    pub(crate) async fn market_data(
        &mut self,
        tx: &mut Tx<'_>,
        account: AccountId,
        instrument: &str,
        symbol: &str,
    ) -> Result<(), StorageError> {
        let f = &self.facts;
        if market_run(f.simulated, instrument) && !f.sectors.iter().any(|(i, _)| i == instrument) {
            // An unmapped symbol is its own sector.
            let sector = crate::sectors::sector_of(tx, instrument)
                .await?
                .unwrap_or_else(|| instrument.to_string());
            let held = crate::sectors::sector_exposure(tx, account, f.run, &sector).await?;
            self.facts.sectors.push((instrument.to_string(), held));
        }
        let f = &self.facts;
        if market_run(f.simulated, instrument) && !f.quotes.iter().any(|q| q.symbol == symbol) {
            if let Some(q) = crate::market_data::latest_quote(tx, account, symbol).await? {
                self.facts.quotes.push(q);
            }
        }
        let f = &self.facts;
        if !market_run(f.simulated, instrument)
            || !f.guards.stale_data
            || f.market.iter().any(|(s, _)| s == symbol)
        {
            return Ok(());
        }
        let blocks = crate::market_data::staleness(tx, account, symbol, f.now)
            .await?
            .blocks_entry();
        self.facts.market.push((symbol.to_string(), blocks));
        Ok(())
    }
}

/// The server's own selection, sizing and first failing gate; a submitted proposal is never
/// trusted.
#[derive(Debug, Clone)]
pub(crate) struct Recomputed {
    /// (instrument_id, strategy_version) the scorer selects under the current mandate policy.
    pub selected: Option<(String, String)>,
    pub assessment: research::Assessment,
    /// A Market run's exit policy, resolved from `relative_exit` at the sized terms; `None` for
    /// fixture runs, whose exit policy is the manifest's.
    pub exit_policy: Option<ExitPolicy>,
}

impl Recomputed {
    /// Why nothing can be sized.
    pub fn refusal(&self) -> StorageError {
        match (&self.assessment.gate, self.assessment.gate_code) {
            (Some((_, message)), Some(code)) => {
                StorageError::Api(ApiError::policy(code, message.clone()))
            }
            (Some((_, message)), None) => api(ErrorCode::PolicyRejected, message.clone()),
            (None, _) => api(ErrorCode::PolicyRejected, "No eligible trade can be sized."),
        }
    }
}

/// [`recompute`] for any run: a fixture run from its session, a Market run from its own snapshot.
pub(crate) async fn recompute_run(
    tx: &mut Tx<'_>,
    run: &RunRow,
    mandate: &MandateState,
    variant: RunVariant,
) -> Result<Recomputed, StorageError> {
    if run.is_market() {
        let terms = recompute_market(tx, run, mandate).await?;
        return checked_stop(tx, mandate, terms).await;
    }
    recompute(tx, run.session()?, mandate, variant).await
}

/// The server's terms of a Market run's proposal on the current mandate.
async fn recompute_market(
    tx: &mut Tx<'_>,
    run: &RunRow,
    mandate: &MandateState,
) -> Result<Recomputed, StorageError> {
    let snap = crate::market_proposal::snapshot(tx, run.run_id).await?;
    let manifest = match &snap.terms.selected {
        Some(s) => Some(load_manifest(tx, &s.strategy_version).await?),
        None => None,
    };
    let r = crate::market_proposal::recompute(
        &snap.terms,
        manifest.as_ref(),
        mandate,
        snap.sector_held,
    );
    Ok(Recomputed {
        selected: r.selected,
        assessment: r.assessment,
        exit_policy: r.exit_policy,
    })
}

/// The terms of an entry that may be admitted: refused when the account's gateway cannot place
/// the mandate's protective stop natively.
pub(crate) async fn recompute(
    tx: &mut Tx<'_>,
    fx: &SessionFixture,
    mandate: &MandateState,
    variant: RunVariant,
) -> Result<Recomputed, StorageError> {
    let terms = recompute_terms(tx, fx, mandate, variant).await?;
    checked_stop(tx, mandate, terms).await
}

async fn checked_stop(
    tx: &mut Tx<'_>,
    mandate: &MandateState,
    terms: Recomputed,
) -> Result<Recomputed, StorageError> {
    if let Some((input, _)) = &terms.assessment.sizing {
        let gateway =
            match connections::gateway_for_account(tx, mandate.account_id, mandate.environment)
                .await
            {
                Ok(gateway) => Some(gateway),
                // A live account that does not route to Alpaca live is refused by the live gate
                // (`LIVE_DISABLED`), not here.
                Err(StorageError::Api(e))
                    if mandate.environment == Environment::Live
                        && e.code == ErrorCode::LiveDisabled =>
                {
                    None
                }
                Err(e) => return Err(e),
            };
        if let Some(gateway) = gateway {
            placeable_stop(
                &mandate.policy,
                &brokers::capabilities_for(gateway, mandate.environment),
                input.stop_trigger,
            )?;
        }
    }
    Ok(terms)
}

/// `storage::research::assess` (`strategy::sizing_input_for` + `risk::size_long`) on current
/// mandate and account state.
async fn recompute_terms(
    tx: &mut Tx<'_>,
    fx: &SessionFixture,
    mandate: &MandateState,
    variant: RunVariant,
) -> Result<Recomputed, StorageError> {
    // A fixture session: fixture versions only (market-only versions are reference data too).
    // Scoped to the fixture's own versions (A §5.4.1), as `ResearchData::load` is.
    let scope: Vec<String> = research::fixture_versions(fx).into_iter().collect();
    let manifests: Vec<Value> = sqlx::query_scalar(&format!(
        "SELECT manifest FROM desk.strategy_version
          WHERE {} AND strategy_version_id = ANY($1) ORDER BY strategy_version_id",
        research::FIXTURE_VERSIONS
    ))
    .bind(&scope)
    .fetch_all(&mut **tx)
    .await?;
    let manifests = manifests
        .into_iter()
        .map(serde_json::from_value)
        .collect::<Result<Vec<StrategyManifest>, _>>()
        .map_err(|e| invalid(format!("strategy manifest: {e}")))?;
    recompute_with(
        &ResearchData {
            fx: fx.clone(),
            manifests,
        },
        mandate,
        variant,
    )
}

fn recompute_with(
    data: &ResearchData,
    mandate: &MandateState,
    variant: RunVariant,
) -> Result<Recomputed, StorageError> {
    let (screen, ranking, _) = data.rank(&mandate.policy);
    let assessment = research::assess(data, &screen, &ranking, mandate, variant)?;
    let selected = ranking
        .selected
        .map(|s| (s.input.instrument_id, s.input.strategy_version));
    Ok(Recomputed {
        selected,
        assessment,
        exit_policy: None,
    })
}

/// The terms of a proposal that a gate evaluation reads.
pub(crate) struct Exposure<'a> {
    pub strategy: &'a str,
    pub cash_reservation: Decimal,
    pub planned_loss: Decimal,
    pub stress_loss: Decimal,
    pub model_cost: Decimal,
    priced_at: Option<DateTime<Utc>>,
    proposal: &'a Proposal,
}

impl<'a> From<&'a Proposal> for Exposure<'a> {
    fn from(p: &'a Proposal) -> Self {
        Self {
            strategy: &p.strategy_version,
            cash_reservation: p.cash_reservation,
            planned_loss: p.planned_loss,
            stress_loss: p.stress_loss,
            model_cost: p.expected_model_cost,
            priced_at: None,
            proposal: p,
        }
    }
}

impl<'a> Exposure<'a> {
    /// `p` (e.g. a decision's effective terms, `EffectiveDto::apply`) priced at `priced_at`.
    pub(crate) fn priced(p: &'a Proposal, priced_at: Option<DateTime<Utc>>) -> Self {
        Self {
            priced_at,
            ..Self::from(p)
        }
    }
}

/// The terms of a stored decision, priced when the desk accepted it.
impl<'a> From<&'a DecisionRow> for Exposure<'a> {
    fn from(d: &'a DecisionRow) -> Self {
        Self {
            priced_at: d.priced_at,
            ..Self::from(&d.proposal)
        }
    }
}

/// The policy view of one proposal against the current mandate.
fn policy_context(
    m: &CurrentMandate,
    p: &Proposal,
    priced_at: Option<DateTime<Utc>>,
) -> risk::PolicyContext {
    let facts = &m.facts;
    let mut policy = m.policy.clone();
    // Nothing is evaluated before the proposal was made.
    let at = facts.now.max(p.decided_at);
    // The quote the terms were priced on ages from the decision on: on the session clock until
    // evaluation, on the wall clock until the desk accepted the decision. How long a person may
    // then take is bounded by the decision expiry, and a decision past it is refused as expired,
    // not as stale.
    let aged_until = priced_at.filter(|_| !facts.simulated).unwrap_or(at);
    let age = if at < p.expires_at {
        (aged_until - p.decided_at).num_milliseconds().max(0)
    } else {
        0
    };
    let (quote_age_ms, reference_price, reference_volume, last_bar) = match &facts.source {
        FactsSource::Fixture(fx) => {
            let quotes = &fx.quotes_at_decision;
            let reference_price = quotes
                .rows
                .iter()
                .find(|q| q.instrument_id == p.instrument_id)
                .and_then(|q| q.bid.checked_add(q.ask))
                .and_then(|sum| sum.checked_div(Decimal::TWO));
            // The last bar the decision could see.
            let reference_volume = (fx.bars.instrument_id == p.instrument_id)
                .then(|| {
                    fx.bars
                        .rows
                        .iter()
                        .rfind(|b| bar_time(fx.session_start, b.0) <= p.decided_at)
                        .map(|b| b.5)
                })
                .flatten();
            let last_bar = fx.bars.rows.last().map_or(0, |b| b.0);
            (
                quotes.quote_age_ms,
                reference_price,
                reference_volume,
                last_bar,
            )
        }
        // A Market run: its own snapshot (quote, last closed bar) and the session close bar. The
        // reference price is the newest ingested quote's mid when one at least as new as the
        // snapshot's exists, so that the slippage gate measures the limit against where the market
        // is at evaluation (submission, T1), not only where it was at the snapshot (R3-4).
        FactsSource::Market(t) => (
            t.quote_age_ms(),
            (t.symbol == p.instrument_id)
                .then(|| market_quote(facts, t).map_or_else(|| t.mid(), market_mid))
                .flatten(),
            (t.symbol == p.instrument_id)
                .then_some(t.last_volume)
                .flatten(),
            t.session_close_bar,
        ),
    };
    let can_hold_overnight = match &facts.source {
        FactsSource::Fixture(_) => p.exit_policy.time_stop_bar > last_bar,
        // A Market position is never carried overnight (lead decision on R3-2 / R2-11): whatever
        // the mandate allows, an entry whose time stop, counted from the minute it is evaluated
        // at, would pass the last full bar is refused. The proposal's time stop is clamped to the
        // close bar, so reaching it means the unclamped one passed the last full bar.
        // Overnight-paper design 3/6: an overnight version holds by design, so the mandate's
        // `overnight_exposure` (set by pinning it on a paper mandate) and a venue that rests a
        // native `gtc` stop decide. Live never holds overnight.
        FactsSource::Market(t)
            if t.hold_sessions.is_some() || p.exit_policy.time_stop_session.is_some() =>
        {
            policy.overnight_exposure = policy.overnight_exposure
                && m.environment == Environment::Paper
                && facts.overnight.as_ref().is_some_and(|o| o.venue_holds);
            true
        }
        FactsSource::Market(t) => {
            policy.overnight_exposure = false;
            let drift = u32::try_from(
                (minute_start(facts.now.max(t.as_of)) - minute_start(t.as_of)).num_minutes(),
            )
            .unwrap_or(u32::MAX);
            p.exit_policy.time_stop_bar.saturating_add(drift)
                > execution::exit_resolve::last_full_bar(last_bar)
        }
    };
    let held = |of: Option<&str>| -> Decimal {
        facts
            .book
            .iter()
            .filter(|(i, _)| of.is_none_or(|of| i == of))
            .map(|(_, notional)| *notional)
            .sum()
    };
    let mut positions: Vec<&str> = facts.book.iter().map(|(i, _)| i.as_str()).collect();
    positions.sort_unstable();
    positions.dedup();
    risk::PolicyContext {
        policy,
        capital: m.capital,
        at_unix: at.timestamp(),
        quote_age_ms: u64::try_from(quote_age_ms.saturating_add(age)).ok(),
        order_types: vec![
            p.order_type.clone(),
            p.exit_policy.protective_stop.order_type.clone(),
        ],
        quantity: p.quantity,
        limit_price: p.limit_price,
        reference_price,
        reference_volume,
        daily_loss_latched: facts.loss.latched,
        drawdown_breached: facts.loss.drawdown_breached,
        cooldown_active: facts.loss.cooldown_active,
        active_positions: u32::try_from(positions.len()).unwrap_or(u32::MAX),
        adds_position: !positions.contains(&p.instrument_id.as_str()),
        orders_today: facts.orders_today,
        gross_exposure: held(None),
        account_exposure: facts.account_exposure,
        issuer_exposure: held(Some(&p.instrument_id)),
        can_hold_overnight,
        guards: facts.guards.policy(),
        // A symbol whose market data was not read blocks (fails closed).
        market_data_blocks: market_run(facts.simulated, &p.instrument_id).then(|| {
            facts
                .market
                .iter()
                .find(|(s, _)| *s == p.symbol)
                .is_none_or(|(_, blocks)| *blocks)
        }),
    }
}

/// The newest ingested quote of a Market run's symbol, if it is at least as new as the snapshot's.
fn market_quote<'a>(
    facts: &'a PolicyFacts,
    t: &crate::market_proposal::MarketTerms,
) -> Option<&'a market::source::MarketQuote> {
    facts
        .quotes
        .iter()
        .find(|q| q.symbol == t.symbol && q.venue_ts >= t.quote_venue_ts)
}

fn market_mid(q: &market::source::MarketQuote) -> Option<Decimal> {
    (q.bid > Decimal::ZERO && q.ask >= q.bid)
        .then(|| {
            q.bid
                .checked_add(q.ask)
                .and_then(|s| s.checked_div(Decimal::TWO))
        })
        .flatten()
}

fn minute_start(at: DateTime<Utc>) -> DateTime<Utc> {
    let secs = at.timestamp();
    DateTime::from_timestamp(secs - secs.rem_euclid(60), 0).unwrap_or(at)
}

/// R3-4: a Market entry whose newest ingested bid is already at or below the proposal's stop
/// trigger (the market fell through the stop since the snapshot) is refused `SLIPPAGE_LIMIT`:
/// it would be bought below its own stop.
fn market_price_moved(m: &CurrentMandate, p: &Proposal) -> Option<(GateCode, String)> {
    let FactsSource::Market(t) = &m.facts.source else {
        return None;
    };
    let q = market_quote(&m.facts, t)?;
    (t.symbol == p.instrument_id && q.bid > Decimal::ZERO && q.bid <= p.stop_trigger).then(|| {
        (
            GateCode::SlippageLimit,
            GateCode::SlippageLimit.message(None, None),
        )
    })
}

/// The first failing mandate gate, then the first failing policy gate. A live mandate fails
/// `LIVE_DISABLED` here: only T1, after the live gate passed, uses [`gate_live`].
pub(crate) fn gate(
    m: &CurrentMandate,
    authority: Authority,
    e: &Exposure<'_>,
) -> Option<(GateCode, String)> {
    gate_live(m, authority, e, false)
}

/// [`gate`] with the outcome of the live gate (`storage::live_access::check_entry`).
pub(crate) fn gate_live(
    m: &CurrentMandate,
    authority: Authority,
    e: &Exposure<'_>,
    live_ready: bool,
) -> Option<(GateCode, String)> {
    overnight_not_paper(m, e.proposal)
        .or_else(|| risk::evaluate_gates(&gate_context(m, authority, e, live_ready)))
        .or_else(|| risk::evaluate_policy(&policy_context(m, e.proposal, e.priced_at)))
        .or_else(|| sector_cap(m, e.proposal))
        .or_else(|| market_price_moved(m, e.proposal))
        .or_else(|| corporate_action(m, e.proposal))
}

/// D10 (a): the account's exposure in the entry's sector stays within `risk::sector` of the
/// mandate's capital, on paper and live alike. Market runs only: a fixture instrument (`SYN:`)
/// sizes up to the whole capital by design, and the seed-42 replays stay unchanged.
fn sector_cap(m: &CurrentMandate, p: &Proposal) -> Option<(GateCode, String)> {
    if !market_run(m.facts.simulated, &p.instrument_id) {
        return None;
    }
    let refused = || {
        let g = GateCode::ExposureLimit;
        Some((g, g.message(None, None)))
    };
    let Some((_, held)) = m.facts.sectors.iter().find(|(i, _)| *i == p.instrument_id) else {
        return refused();
    };
    let (Some(notional), Some(cap)) = (
        p.limit_price.checked_mul(Decimal::from(p.quantity)),
        risk::sector::sector_cap(m.capital),
    ) else {
        return refused();
    };
    risk::sector::sector_check(*held, notional, cap)
}

/// Whether `p` holds overnight: its session time stop, or the Market snapshot's hold.
fn overnight(m: &CurrentMandate, p: &Proposal) -> bool {
    p.exit_policy.time_stop_session.is_some()
        || matches!(&m.facts.source, FactsSource::Market(t) if t.hold_sessions.is_some())
}

/// Overnight-paper design 10: an overnight entry on anything but paper is `OVERNIGHT_NOT_PAPER`,
/// ahead of every other gate (live readiness included).
fn overnight_not_paper(m: &CurrentMandate, p: &Proposal) -> Option<(GateCode, String)> {
    (overnight(m, p) && (m.environment != Environment::Paper || p.environment != m.environment))
        .then(|| {
            let g = GateCode::OvernightNotPaper;
            (g, g.message(None, None))
        })
}

/// Overnight-paper design 8 (owner decision ON-1): never hold through an ex-date; an unread or
/// stale source refuses. Missing facts refuse.
fn corporate_action(m: &CurrentMandate, p: &Proposal) -> Option<(GateCode, String)> {
    if !overnight(m, p) {
        return None;
    }
    m.facts
        .overnight
        .as_ref()
        .map_or(Some(GateCode::CorporateAction), |o| o.corporate)
        .map(|g| (g, g.message(None, None)))
}

/// The mandate gate input of [`gate_live`] (also the base of a plan negotiation's issues).
pub(crate) fn gate_context(
    m: &CurrentMandate,
    authority: Authority,
    e: &Exposure<'_>,
    live_ready: bool,
) -> risk::GateContext {
    risk::GateContext {
        mandate: risk::GateMandate {
            paused: m.paused,
            authority,
            strategies: m.strategies.clone(),
            capital: m.capital,
            // #10: the throttled loss, so an amendment cannot widen the stop back past it.
            planned_loss: m.sizing_planned_loss,
            stress_limit: m.stress_limit,
            daily_loss: m.daily_loss,
            daily_model_budget: m.daily_model_budget,
        },
        account_available: m.account_available,
        account_paused: m.account_paused,
        environment: m.environment,
        live_ready,
        outstanding_order: m.outstanding_order,
        strategy: e.strategy.to_string(),
        cash_reservation: e.cash_reservation,
        planned_loss_at_stop: e.planned_loss,
        stress_loss: e.stress_loss,
        expected_model_cost: e.model_cost,
    }
}

/// The authority that applies to an existing decision under the current mandate.
pub(crate) fn gate_authority(decision: DecisionAuthority, mandate: Authority) -> Authority {
    match decision {
        DecisionAuthority::MandateAuthorized => Authority::AutoPaper,
        _ => mandate,
    }
}

/// A strategy that needs a native protective stop is ineligible on an adapter without one.
pub(crate) fn native_protection(
    manifest: &StrategyManifest,
    capabilities: &brokers::Capabilities,
) -> Result<(), StorageError> {
    let required =
        manifest.requires_native_protection || manifest.exit_policy.protective_stop.native_required;
    if required && !capabilities.native_stop {
        return Err(api(ErrorCode::PolicyRejected, NATIVE_PROTECTION_MESSAGE));
    }
    Ok(())
}

/// What the stop planner may use on a gateway.
pub(crate) fn stop_support(capabilities: &brokers::Capabilities) -> StopSupport {
    StopSupport {
        native_stop: capabilities.native_stop,
        stop_limit: capabilities.order_types.iter().any(|t| t == "stop_limit"),
    }
}

/// Protection must be able to place the mandate's stop policy as asked, as a native order.
fn placeable_stop(
    policy: &MandatePolicy,
    capabilities: &brokers::Capabilities,
    trigger: Decimal,
) -> Result<(), StorageError> {
    protective_stop(policy, stop_support(capabilities), trigger)
        .map(|_| ())
        .map_err(|reason| {
            tracing::info!(reason, "entry refused: the stop policy cannot be placed");
            api(ErrorCode::PolicyRejected, NATIVE_PROTECTION_MESSAGE)
        })
}

/// A trace event of the account service.
pub(crate) fn account_event(
    run: &RunRow,
    decision: Option<DecisionId>,
    event_type: EventType,
    key: impl std::fmt::Display,
    summary: impl Into<String>,
    payload: Value,
) -> NewEvent {
    NewEvent {
        run_id: run.run_id,
        account_id: run.account_id,
        environment: run.environment,
        decision_id: decision,
        event_type,
        producer: "account.admission".into(),
        producer_key: format!("{event_type}:{key}"),
        occurred_at: run.now(),
        parent_event_ids: Vec::new(),
        causation_id: None,
        strategy_version: None,
        evidence_refs: Vec::new(),
        summary: summary.into(),
        payload,
        display: None,
        tape: false,
    }
}

/// Ends the simulated session at `bar` or later, writing the activity lines of the bars passed.
async fn end_clock(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: &mut RunRow,
    bar: u32,
) -> Result<(), StorageError> {
    let target = run.bar.max(bar);
    sqlx::query(
        "UPDATE desk.run_clock SET bar = $2, awaiting = NULL, terminal = true, updated_at = now()
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.run_id.as_uuid())
    .bind(target as i32)
    .execute(&mut **tx)
    .await?;
    for passed in run.bar + 1..=target {
        trace::activity_for_bar(tx, tenant, run.run_id, passed).await?;
    }
    run.bar = target;
    Ok(())
}

async fn set_run_terminal(
    tx: &mut Tx<'_>,
    run: RunId,
    status: RunStatus,
    reason: &str,
    code: Option<&str>,
) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE desk.workflow_run SET status = $2, reason = $3, terminal_reason_code = $4,
                updated_at = now()
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.as_uuid())
    .bind(status.as_str())
    .bind(reason)
    .bind(code)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Releases the run's held model reservations that have no call with unknown billing. Budgets are
/// moved in the same lock order as `storage::usage`: run, then day.
async fn release_usage_reservations(tx: &mut Tx<'_>, run: &RunRow) -> Result<(), StorageError> {
    let released: Vec<Decimal> = sqlx::query_scalar(
        "UPDATE desk.usage_reservation r SET state = 'released'
          WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1 AND r.state = 'held'
            AND NOT EXISTS (SELECT 1 FROM desk.usage_attempt a
                             WHERE a.tenant_id = r.tenant_id
                               AND a.reservation_id = r.reservation_id
                               AND a.finality IN ('in_flight','pending'))
          RETURNING r.max_cost_usd",
    )
    .bind(run.run_id.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let total: Decimal = released.into_iter().sum();
    if total.is_zero() {
        return Ok(());
    }
    // M1: every budget row of the run (run, mandate day, and the Market day cap) in lock order.
    let tenant: uuid::Uuid = sqlx::query_scalar("SELECT desk.current_tenant()")
        .fetch_one(&mut **tx)
        .await?;
    crate::usage::release_reserved(tx, TenantId::from_uuid(tenant), run.run_id, total).await?;
    Ok(())
}

/// Where the 'Entry blocked' tape event goes.
struct Blocked<'a> {
    code: &'a str,
    message: &'a str,
    bar: u32,
    role: i16,
}

async fn abstain_in_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: &mut RunRow,
    blocked: &Blocked<'_>,
) -> Result<(), StorageError> {
    let Blocked {
        code,
        message,
        bar,
        role,
    } = *blocked;
    sqlx::query(
        "UPDATE desk.decision SET status = 'rejected', gate_message = $2, decided_at = now()
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND status = 'pending_approval'",
    )
    .bind(run.run_id.as_uuid())
    .bind(message)
    .execute(&mut **tx)
    .await?;
    set_run_terminal(tx, run.run_id, RunStatus::Abstained, message, Some(code)).await?;
    run.status = RunStatus::Abstained;
    end_clock(tx, tenant, run, bar).await?;

    let template = tape_template(run, "run.abstained")?;
    let detail = template.detail.replace("{gate_message}", message);
    let mut ev = account_event(
        run,
        None,
        EventType::RunAbstained,
        run.run_id,
        detail.clone(),
        json!({ "reason_code": code, "message": message }),
    );
    if run.simulated {
        ev.occurred_at = bar_time(run.session_start, bar);
    }
    ev.display = Some(TapeDisplay {
        bar,
        role,
        kind: TapeKind::Gate,
        title: template.title,
        detail,
        qty: 0,
        price: Decimal::ZERO,
    });
    ev.tape = true;
    trace::append(tx, tenant, ev).await?;
    release_usage_reservations(tx, run).await?;
    // Receipts are built from a fixture session's economics; a Market run's receipt is not built
    // yet (its trace and ledger postings are the record).
    if !run.is_market() {
        settlement::settle_receipt(tx, tenant, run.run_id).await?;
    }
    Ok(())
}

/// A gateway tape template of the run: the fixture session's, or for a Market run the neutral
/// Market wording (`market_tape`), shown at the run's current bar.
pub(crate) fn tape_template(
    run: &RunRow,
    name: &str,
) -> Result<domain::fixture::TapeTemplate, StorageError> {
    if run.is_market() {
        return crate::market_tape::template(name)
            .map(|mut t| {
                t.bar = Some(run.bar);
                t
            })
            .ok_or_else(|| invalid(format!("no {name} market tape template")));
    }
    run.session()?
        .gateway_template(name)
        .ok_or_else(|| invalid(format!("no {name} tape template")))
}

async fn admitted(tx: &mut Tx<'_>, run: RunId) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.decision
          WHERE tenant_id = desk.current_tenant() AND run_id = $1
            AND status IN ('approved','auto_authorized'))",
    )
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?)
}

/// Whether the run has an order that is still working or has filled.
async fn traded(tx: &mut Tx<'_>, run: RunId) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND run_id = $1
            AND (filled_qty > 0 OR state NOT IN ('rejected','expired','canceled')))",
    )
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?)
}

// ---------------------------------------------------------------------------------------------
// submit_proposal
// ---------------------------------------------------------------------------------------------

fn outcome(d: &DecisionRow, run: &RunRow) -> ProposalOutcomeDto {
    ProposalOutcomeDto {
        decision_id: d.decision_id,
        proposal_digest: d.digest.clone(),
        authority: d.authority,
        status: d.status,
        expires_at: d.expires_at,
        run_status: run.status,
        gate_message: d.gate_message.clone(),
    }
}

fn terms_mismatch(violations: Vec<Violation>) -> StorageError {
    let fields: Vec<&str> = violations.iter().map(|v| v.field.as_str()).collect();
    StorageError::Api(ApiError {
        next_action: Some("abstain".into()),
        message: format!(
            "TERMS_MISMATCH: the proposal differs from the server recomputation ({}).",
            fields.join(", ")
        ),
        violations,
        ..ApiError::new(ErrorCode::Validation, "")
    })
}

/// What a proposal's run fixes about its terms: the symbol of the instrument, the exit policy, the
/// snapshot and the latest allowed expiry.
pub(crate) struct RunTerms {
    symbol: Option<String>,
    exit_policy: Option<ExitPolicy>,
    snapshot_id: Option<String>,
    snapshot_digest: Option<String>,
    /// A Market proposal is made when its snapshot was taken.
    decided_at: Option<DateTime<Utc>>,
    latest_expiry: DateTime<Utc>,
    /// The evidence the proposal may cite (R-F F7).
    evidence: CitableEvidence,
}

/// What a proposal's `evidence_refs` are checked against (R-F F7): never trusted as sent.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CitableEvidence {
    /// Refs the run's pinned snapshot allows the proposal to cite.
    allowed: Vec<String>,
    /// Whether a proposal that cites nothing is refused.
    required: bool,
}

impl CitableEvidence {
    /// A fixture run: the confirmed releases about the instrument in the pinned snapshot, the
    /// set the proposal builder and `pin_snapshot` cite. A proposal must cite at least one.
    fn fixture(
        fx: &SessionFixture,
        snapshot: Option<&market::SnapshotManifest>,
        instrument: &str,
    ) -> Self {
        let allowed = snapshot.map_or_else(Vec::new, |snap| {
            let pinned: Vec<_> = market::evidence_as_of(fx, snap.as_of)
                .into_iter()
                .filter(|e| e.instrument_id.as_deref() == Some(instrument))
                .filter(|e| snap.evidence_refs.contains(&e.r#ref))
                .collect();
            market::resolve_syndication(&pinned)
                .into_iter()
                .filter(|e| e.confirmed)
                .map(|e| e.evidence_ref)
                .collect()
        });
        Self {
            allowed,
            required: true,
        }
    }

    /// A Market run has no fixture evidence: its snapshot pins the vendor news refs the run saw
    /// at start (`market_runs`), and the server-built proposal cites exactly those. A run that
    /// saw no news pins none, so only then may the proposal cite nothing.
    fn market(snapshot_refs: Vec<String>) -> Self {
        Self {
            required: !snapshot_refs.is_empty(),
            allowed: snapshot_refs,
        }
    }

    /// Every cited ref is allowed, and something is cited when the run requires it.
    fn admits(&self, cited: &[String]) -> bool {
        cited.iter().all(|r| self.allowed.contains(r)) && !(self.required && cited.is_empty())
    }
}

/// [`RunTerms`] of a fixture run (its session) or a Market run (its own snapshot).
async fn run_terms(
    tx: &mut Tx<'_>,
    run: &RunRow,
    p: &Proposal,
    manifest: &StrategyManifest,
    server: &Recomputed,
) -> Result<RunTerms, StorageError> {
    if run.is_market() {
        let snap = crate::market_proposal::snapshot(tx, run.run_id).await?;
        return Ok(RunTerms {
            symbol: run.market_symbol.clone(),
            exit_policy: server.exit_policy.clone(),
            snapshot_id: Some(snap.snapshot_id),
            snapshot_digest: Some(snap.digest),
            decided_at: Some(snap.terms.as_of),
            latest_expiry: snap.terms.expires_at(),
            evidence: CitableEvidence::market(snap.evidence_refs),
        });
    }
    let fx = run.session()?;
    let snapshot_digest: Option<String> =
        sqlx::query_scalar("SELECT digest FROM desk.snapshot WHERE snapshot_id = $1")
            .bind(&p.snapshot_id)
            .fetch_optional(&mut **tx)
            .await?;
    // The run's own pinned snapshot (not the id the proposal names) decides what may be cited.
    let pinned: Option<Value> =
        sqlx::query_scalar("SELECT manifest FROM desk.snapshot WHERE snapshot_id = $1")
            .bind(&run.snapshot_id)
            .fetch_optional(&mut **tx)
            .await?;
    let pinned: Option<market::SnapshotManifest> =
        pinned
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| invalid(format!("snapshot manifest: {e}")))?;
    Ok(RunTerms {
        symbol: fx
            .instruments
            .iter()
            .find(|i| i.instrument_id == p.instrument_id)
            .map(|i| i.symbol.clone()),
        exit_policy: Some(manifest.exit_policy.clone()),
        snapshot_id: run.snapshot_id.clone(),
        snapshot_digest,
        decided_at: None,
        latest_expiry: fx.expires_at(),
        evidence: CitableEvidence::fixture(fx, pinned.as_ref(), &p.instrument_id),
    })
}

fn check_terms(
    p: &Proposal,
    run: &RunRow,
    terms: &RunTerms,
    manifest: &StrategyManifest,
    mandate: &MandateState,
    server: &Recomputed,
) -> Result<(), StorageError> {
    let symbol = terms.symbol.as_deref();
    let input = server.assessment.sizing.as_ref().map(|(i, _)| i);
    let sizing = server.assessment.sizing.as_ref().map(|(_, s)| s);
    let selected = server.selected.as_ref();
    let checks = [
        ("schema_version", p.schema_version == 1),
        ("run_id", p.run_id == run.run_id),
        ("account_id", p.account_id == run.account_id),
        ("environment", p.environment == run.environment),
        ("mandate_id", p.mandate_id == run.mandate_id),
        (
            "mandate_revision",
            p.mandate_revision == run.mandate_revision && p.mandate_revision == mandate.revision,
        ),
        ("policy_digest", p.policy_digest == mandate.policy_digest),
        (
            "instrument_id",
            selected.is_some_and(|(i, _)| *i == p.instrument_id),
        ),
        (
            "strategy_version",
            selected.is_some_and(|(_, v)| *v == p.strategy_version),
        ),
        ("symbol", symbol == Some(p.symbol.as_str())),
        ("side", p.side == "buy"),
        ("order_type", p.order_type == "limit"),
        ("variant", p.variant == run.variant),
        (
            "strategy_digest",
            p.strategy_digest == manifest.content_digest,
        ),
        (
            "exit_policy",
            terms.exit_policy.as_ref() == Some(&p.exit_policy),
        ),
        (
            "snapshot_id",
            Some(p.snapshot_id.as_str()) == terms.snapshot_id.as_deref(),
        ),
        (
            "snapshot_digest",
            Some(p.snapshot_digest.as_str()) == terms.snapshot_digest.as_deref(),
        ),
        ("evidence_refs", terms.evidence.admits(&p.evidence_refs)),
        (
            "decided_at",
            terms.decided_at.is_none_or(|at| at == p.decided_at),
        ),
        (
            "expires_at",
            p.expires_at > p.decided_at && p.expires_at <= terms.latest_expiry,
        ),
        ("quantity", sizing.is_some_and(|s| s.quantity == p.quantity)),
        (
            "cash_reservation",
            sizing.is_some_and(|s| s.cash_reservation == p.cash_reservation),
        ),
        (
            "limit_price",
            input.is_some_and(|i| i.entry_limit == p.limit_price),
        ),
        (
            "stop_trigger",
            input.is_some_and(|i| i.stop_trigger == p.stop_trigger),
        ),
        (
            "fee_reserve",
            input.is_some_and(|i| i.fee_reserve == p.fee_reserve),
        ),
        (
            "planned_loss",
            sizing.is_some_and(|s| s.planned_loss_at_stop == p.planned_loss),
        ),
        (
            "stress_exit_price",
            input.is_some_and(|i| i.stress_exit_price == p.stress_exit_price),
        ),
        (
            "stress_loss",
            sizing.is_some_and(|s| s.stress_loss == p.stress_loss),
        ),
        (
            "expected_model_cost",
            input.is_some_and(|i| i.expected_model_cost == p.expected_model_cost),
        ),
    ];
    let violations: Vec<Violation> = checks
        .iter()
        .filter(|(_, ok)| !ok)
        .map(|(field, _)| Violation {
            field: (*field).into(),
            message: "differs from the server value".into(),
        })
        .collect();
    if violations.is_empty() {
        Ok(())
    } else {
        Err(terms_mismatch(violations))
    }
}

async fn insert_decision(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    d: &DecisionRow,
    created_at: DateTime<Utc>,
) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT INTO desk.decision (tenant_id, decision_id, run_id, account_id, environment,
           mandate_id, mandate_revision, proposal, proposal_digest, authority, status, expires_at,
           gate_message, created_at)
         VALUES ($1,$2,$3,$4,$5::desk.environment,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
    )
    .bind(tenant.as_uuid())
    .bind(d.decision_id.as_uuid())
    .bind(d.run_id.as_uuid())
    .bind(d.account_id.as_uuid())
    .bind(d.environment.as_str())
    .bind(d.mandate_id.as_uuid())
    .bind(d.mandate_revision)
    .bind(to_json(&d.proposal)?)
    .bind(&d.digest)
    .bind(d.authority.as_str())
    .bind(d.status.as_str())
    .bind(d.expires_at)
    .bind(&d.gate_message)
    .bind(created_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn approval_requested(run: &RunRow, d: &DecisionRow) -> NewEvent {
    let mut ev = account_event(
        run,
        Some(d.decision_id),
        EventType::ApprovalRequested,
        d.decision_id,
        "Approval requested for the proposed entry.",
        json!({
            "decision_id": d.decision_id, "proposal_digest": d.digest,
            "authority": d.authority, "expires_at": d.expires_at,
        }),
    );
    ev.strategy_version = Some(d.proposal.strategy_version.clone());
    ev.evidence_refs = d.proposal.evidence_refs.clone();
    ev
}

/// `risk.rejected`: the refusal and, when the sizing was explained, its binding, caps and
/// quantity (no generated id in the payload).
fn risk_rejected(
    run: &RunRow,
    decision: DecisionId,
    code: &str,
    message: &str,
    risk: Option<&RiskDecisionRow>,
) -> NewEvent {
    let mut payload = json!({ "reason_code": code, "message": message });
    if let (Some(r), Some(map)) = (risk, payload.as_object_mut()) {
        if let Value::Object(fields) = r.event_fields() {
            map.extend(fields);
        }
    }
    account_event(
        run,
        Some(decision),
        EventType::RiskRejected,
        decision,
        "Risk refused the entry.",
        payload,
    )
}

async fn set_awaiting(
    tx: &mut Tx<'_>,
    run: RunId,
    awaiting: Option<&str>,
) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE desk.run_clock SET awaiting = $2, updated_at = now()
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.as_uuid())
    .bind(awaiting)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

struct Submission {
    proposal: Proposal,
    authority_override: Option<Authority>,
    now: DateTime<Utc>,
    /// The operator's live flag (`DESK_LIVE_TRADING`).
    live_trading: bool,
}

async fn submit_in_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run_id: RunId,
    s: &Submission,
) -> Result<DecisionId, StorageError> {
    let head = load_run(tx, run_id).await?;
    lock_admission(tx, head.account_id, head.mandate_id).await?;
    let mut run = lock_run(tx, run_id).await?;
    let digest = canonical_digest(&s.proposal);
    let existing: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT decision_id, run_id FROM desk.decision
          WHERE tenant_id = desk.current_tenant() AND proposal_digest = $1",
    )
    .bind(&digest)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((id, owner)) = existing {
        return if owner == run_id.as_uuid() {
            Ok(DecisionId::from_uuid(id))
        } else {
            Err(StorageError::Conflict(
                "This proposal belongs to another run.".into(),
            ))
        };
    }
    let live: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.decision
          WHERE tenant_id = desk.current_tenant() AND run_id = $1
            AND status <> 'superseded')",
    )
    .bind(run_id.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    if live || run.status != RunStatus::Researching {
        return Err(StorageError::Conflict(
            "The run no longer accepts a proposal.".into(),
        ));
    }

    let p = &s.proposal;
    // Ennead_8 A §4.1: a final target needs a remainder after the scale-out (and ordered,
    // two-decimal levels). Checked before the recomputation so its own message shows.
    if let Err(e) = strategy::check_final_target(&p.exit_policy, p.quantity) {
        let message = e.to_string();
        return Err(StorageError::Api(ApiError {
            violations: vec![Violation {
                field: "exit_policy.final_target".into(),
                message: message.clone(),
            }],
            ..ApiError::new(ErrorCode::Validation, message)
        }));
    }
    let mut mandate = current_mandate_at(tx, run.mandate_id, run_id, Some(s.now)).await?;
    mandate
        .market_data(tx, run.account_id, &p.instrument_id, &p.symbol)
        .await?;
    let manifest = load_manifest(tx, &p.strategy_version).await?;
    // A stop type the gateway lacks is refused by T1, not here.
    let server = if run.is_market() {
        recompute_market(tx, &run, &mandate).await?
    } else {
        recompute_terms(tx, run.session()?, &mandate, run.variant).await?
    };
    let terms = run_terms(tx, &run, p, &manifest, &server).await?;
    check_terms(p, &run, &terms, &manifest, &mandate, &server)?;

    let authority = s
        .authority_override
        .or(run.evaluation.then_some(Authority::AutoPaper))
        .unwrap_or(mandate.authority);
    // A live decision is created only when the live gate would admit its entry now (wall
    // clock, the run's persisted source); otherwise it is rejected `LIVE_DISABLED` as before.
    // T1 checks the gate again under the account lock.
    let live_ready = run.environment == Environment::Live
        && crate::live_access::check_entry(
            tx,
            run.account_id,
            s.live_trading,
            s.now,
            run.run_source,
            authority == Authority::AutoPaper,
        )
        .await
        .map_or_else(
            |e| match e {
                // A refusal means "not ready"; any other error aborts the submission.
                StorageError::Api(ref api) if api.code == ErrorCode::LiveDisabled => Ok(false),
                other => Err(other),
            },
            |()| Ok(true),
        )?;
    // R3-6: a live entry needs an approved, reviewed strategy version (or a person's approval of
    // it); the refusal shows here with its own message, and T1 checks it again.
    let strategy_refused = live_ready
        && match crate::live_access::check_strategy(tx, &p.strategy_version).await {
            Ok(()) => false,
            Err(StorageError::Api(ref api)) if api.code == ErrorCode::LiveDisabled => true,
            Err(other) => return Err(other),
        };
    let live_ready = live_ready && !strategy_refused;
    let mut failed = gate_live(&mandate, authority, &Exposure::from(p), live_ready);
    if strategy_refused {
        if let Some((GateCode::LiveDisabled, message)) = &mut failed {
            *message = crate::live_access::STRATEGY_NOT_APPROVED.to_string();
        }
    }
    let mut decision = DecisionRow {
        decision_id: DecisionId::new_v4(),
        run_id,
        account_id: run.account_id,
        environment: run.environment,
        mandate_id: run.mandate_id,
        mandate_revision: mandate.revision,
        proposal: p.clone(),
        digest,
        authority: match authority {
            Authority::Review => DecisionAuthority::ApprovalRequired,
            Authority::AutoPaper => DecisionAuthority::MandateAuthorized,
            Authority::ResearchOnly => DecisionAuthority::ResearchOnly,
        },
        // T1 turns a mandate-authorised decision into 'auto_authorized'.
        status: DecisionStatus::PendingApproval,
        expires_at: p.expires_at,
        gate_message: None,
        priced_at: None,
    };
    if let Some((_, message)) = &failed {
        decision.status = DecisionStatus::Rejected;
        decision.gate_message = Some(message.clone());
    }
    insert_decision(tx, tenant, &decision, s.now).await?;
    run.decided = Some(p.decided_at);
    trace::append(tx, tenant, approval_requested(&run, &decision)).await?;
    // S2: the risk decision of the submission, refused or not, in the decision's transaction.
    let risk = match &server.assessment.explained {
        Some(explained) => {
            let row = RiskDecisionRow::of(
                run_id,
                Some(decision.decision_id),
                explained,
                failed.as_ref().map(|(c, m)| (c.as_str(), m.as_str())),
                &mandate.policy_digest,
                s.now,
            )?;
            crate::risk_decision::record(tx, &row).await?;
            Some(row)
        }
        None => None,
    };
    match failed {
        Some((code, message)) => {
            let ev = risk_rejected(
                &run,
                decision.decision_id,
                code.as_str(),
                &message,
                risk.as_ref(),
            );
            trace::append(tx, tenant, ev).await?;
            let template = tape_template(&run, "run.abstained")?;
            let blocked = Blocked {
                code: code.as_str(),
                message: &message,
                bar: template.bar.unwrap_or(6),
                role: template.role,
            };
            abstain_in_tx(tx, tenant, &mut run, &blocked).await?;
        }
        None => {
            let awaiting =
                (decision.authority == DecisionAuthority::ApprovalRequired).then_some("approval");
            set_awaiting(tx, run_id, awaiting).await?;
        }
    }
    Ok(decision.decision_id)
}

async fn read_outcome(
    pool: &PgPool,
    tenant: TenantId,
    id: DecisionId,
) -> Result<(DecisionRow, ProposalOutcomeDto), StorageError> {
    let mut t = tx::scoped_snapshot(pool, tenant).await?;
    let d = load_decision(&mut t, id, false).await?;
    let run = load_run(&mut t, d.run_id).await?;
    let dto = outcome(&d, &run);
    Ok((d, dto))
}

/// S2: T1 refused the decision's terms (its own transaction rolled back), so their risk decision
/// is stored refused with the caps sized before, and `risk.rejected` is appended. Once per
/// decision: nothing is added when its latest row is already refused.
async fn refuse_risk_in_tx(
    t: &mut Tx<'_>,
    tenant: TenantId,
    run: &RunRow,
    decision: DecisionId,
    code: &str,
    message: &str,
    now: DateTime<Utc>,
) -> Result<(), StorageError> {
    let risk = match crate::risk_decision::for_decision(t, decision).await? {
        Some(prior) if !prior.authorized => return Ok(()),
        Some(prior) => {
            let row = RiskDecisionRow {
                authorized: false,
                gate_code: Some(code.to_string()),
                gate_message: Some(message.to_string()),
                as_of: now,
                ..prior
            };
            crate::risk_decision::record(t, &row).await?;
            Some(row)
        }
        None => None,
    };
    let ev = risk_rejected(run, decision, code, message, risk.as_ref());
    trace::append(t, tenant, ev).await?;
    Ok(())
}

/// T1 refused a person's approval: the refused risk decision is committed (see
/// [`refuse_risk_in_tx`]) but the run does not abstain; the decision stays pending, so the
/// person may approve again once the refusal clears.
pub(crate) async fn refuse_approval(
    pool: &PgPool,
    tenant: TenantId,
    decision: DecisionId,
    code: String,
    message: String,
    now: DateTime<Utc>,
) -> Result<(), StorageError> {
    let args = Arc::new((code, message));
    tx::with_retry(pool, tenant, move |t| {
        let args = args.clone();
        async move {
            let d = load_decision(t, decision, true).await?;
            if d.status != DecisionStatus::PendingApproval {
                return Ok(());
            }
            let run = load_run(t, d.run_id).await?;
            refuse_risk_in_tx(t, tenant, &run, decision, &args.0, &args.1, now).await
        }
        .boxed()
    })
    .await
}

/// T1 refused a mandate-authorised entry: a completed business decision, so the run abstains.
async fn reject_unadmitted(
    pool: &PgPool,
    tenant: TenantId,
    run_id: RunId,
    decision: DecisionId,
    code: String,
    message: String,
    now: DateTime<Utc>,
) -> Result<(), StorageError> {
    let args = Arc::new((code, message));
    tx::with_retry(pool, tenant, move |t| {
        let args = args.clone();
        async move {
            let head = load_run(t, run_id).await?;
            lock_admission(t, head.account_id, head.mandate_id).await?;
            let mut run = lock_run(t, run_id).await?;
            if run.status.is_terminal() || admitted(t, run_id).await? {
                return Ok(());
            }
            refuse_risk_in_tx(t, tenant, &run, decision, &args.0, &args.1, now).await?;
            let template = tape_template(&run, "run.abstained")?;
            let blocked = Blocked {
                code: &args.0,
                message: &args.1,
                bar: template.bar.unwrap_or(6),
                role: template.role,
            };
            abstain_in_tx(t, tenant, &mut run, &blocked).await
        }
        .boxed()
    })
    .await
}

/// Recomputes terms and gates, creates the decision and applies authority. Submitting the same
/// proposal again returns the same decision.
pub async fn submit_proposal(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    proposal: Proposal,
    ctx: SubmitContext,
    clock: &dyn Clock,
) -> Result<ProposalOutcomeDto, StorageError> {
    submit_proposal_gated(pool, tenant, run, proposal, ctx, clock, false).await
}

/// `submit_proposal` with the operator's live flag (`DESK_LIVE_TRADING`). A mandate-authorised
/// entry goes through the gated accept with `automatic = true`, so on a live account the live
/// gate decides (authority "auto", unexpired, unrevoked, a Market run); with the flag off it is
/// refused exactly as before.
pub async fn submit_proposal_gated(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    proposal: Proposal,
    ctx: SubmitContext,
    clock: &dyn Clock,
    live_trading: bool,
) -> Result<ProposalOutcomeDto, StorageError> {
    let submission = Arc::new(Submission {
        proposal,
        authority_override: ctx.authority_override,
        now: clock.now(),
        live_trading,
    });
    let id = tx::with_retry(pool, tenant, move |t| {
        let s = submission.clone();
        async move { submit_in_tx(t, tenant, run, &s).await }.boxed()
    })
    .await?;
    admit_mandate_authorized(pool, tenant, run, id, clock.now(), live_trading).await
}

/// Creates the decision of a server-built proposal inside the caller's transaction (a Market
/// run's start): the same recompute, terms check, live gate and gates as `submit_proposal`.
/// After commit, call [`admit_mandate_authorized`]. `authority_override` forces an authority
/// (a Market requote forces `Review`: a person approves it, FIX-MKT2 / R3-11).
pub(crate) async fn submit_server_proposal_with(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
    proposal: Proposal,
    now: DateTime<Utc>,
    live_trading: bool,
    authority_override: Option<Authority>,
) -> Result<DecisionId, StorageError> {
    let s = Submission {
        proposal,
        authority_override,
        now,
        live_trading,
    };
    submit_in_tx(tx, tenant, run, &s).await
}

/// Abstains a run inside the caller's transaction, at the run's current bar (role -1).
pub(crate) async fn abstain_run_in_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run_id: RunId,
    code: &str,
    message: &str,
) -> Result<(), StorageError> {
    let mut run = lock_run(tx, run_id).await?;
    let template = tape_template(&run, "run.abstained")?;
    let blocked = Blocked {
        code,
        message,
        bar: template.bar.unwrap_or(run.bar),
        role: template.role,
    };
    abstain_in_tx(tx, tenant, &mut run, &blocked).await
}

/// A mandate-authorised decision goes through the gated accept with `automatic = true`; a T1
/// refusal abstains the run. Other decisions are returned as they are.
pub(crate) async fn admit_mandate_authorized(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    id: DecisionId,
    now: DateTime<Utc>,
    live_trading: bool,
) -> Result<ProposalOutcomeDto, StorageError> {
    let (d, dto) = read_outcome(pool, tenant, id).await?;
    if d.authority != DecisionAuthority::MandateAuthorized
        || d.status != DecisionStatus::PendingApproval
    {
        return Ok(dto);
    }
    let input = ApproveInput {
        decision_id: id,
        proposal_digest: d.digest,
        account_id: d.account_id,
        environment: d.environment,
        expires_at: d.expires_at,
        idem_key: format!("mandate:{id}"),
    };
    let principal = PrincipalCtx { tenant, user: None };
    let gate = admission::LiveGate {
        operator_enabled: live_trading,
        now,
    };
    match admission::accept_gated(pool, &principal, input, true, gate).await {
        Ok(_) => {}
        Err(StorageError::Api(e)) if admission::t1_refusal(e.code) => {
            let code = e.gate.map_or(e.code.as_str(), GateCode::as_str);
            reject_unadmitted(pool, tenant, run, id, code.into(), e.message, now).await?;
        }
        Err(e) => return Err(e),
    }
    Ok(read_outcome(pool, tenant, id).await?.1)
}

// ---------------------------------------------------------------------------------------------
// abstain
// ---------------------------------------------------------------------------------------------

/// Terminal no-trade outcome of a run with no working order and no fill: before admission, or
/// after the admitted entry died unfilled. Repeating it changes nothing.
pub async fn abstain(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    reason_code: &str,
    message: &str,
    display_bar: u32,
    role: i16,
) -> Result<(), StorageError> {
    abstain_with(
        pool,
        tenant,
        None,
        run,
        reason_code,
        message,
        display_bar,
        role,
    )
    .await
}

/// `abstain` for the account's writer: refused with `Fenced` inside the same transaction unless
/// `epoch` is still the account's writer epoch (R-D 11).
#[allow(clippy::too_many_arguments)]
pub async fn abstain_fenced(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    epoch: i64,
    run: RunId,
    reason_code: &str,
    message: &str,
    display_bar: u32,
    role: i16,
) -> Result<(), StorageError> {
    abstain_with(
        pool,
        tenant,
        Some((account, epoch)),
        run,
        reason_code,
        message,
        display_bar,
        role,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn abstain_with(
    pool: &PgPool,
    tenant: TenantId,
    fence: Option<(AccountId, i64)>,
    run: RunId,
    reason_code: &str,
    message: &str,
    display_bar: u32,
    role: i16,
) -> Result<(), StorageError> {
    // A wall-clock (Market) run's bars are session minutes 0..389; fixture sessions have 0..23.
    let refuse = || {
        api(
            ErrorCode::Validation,
            "display.bar must be 0..23 (0..389 on a wall-clock run) and display.role -1..8.",
        )
    };
    if display_bar > 389 || !(-1..=8).contains(&role) {
        return Err(refuse());
    }
    let args = Arc::new((reason_code.to_string(), message.to_string()));
    tx::with_retry(pool, tenant, move |t| {
        let args = args.clone();
        async move {
            if let Some((account, epoch)) = fence {
                crate::lease::check(t, account, epoch).await?;
            }
            let head = load_run(t, run).await?;
            if head.simulated && display_bar > 23 {
                return Err(refuse());
            }
            lock_admission(t, head.account_id, head.mandate_id).await?;
            let mut row = lock_run(t, run).await?;
            if row.status == RunStatus::Abstained {
                return Ok(());
            }
            if !matches!(
                row.status,
                RunStatus::Researching | RunStatus::ReviewReady | RunStatus::Accepted
            ) || traded(t, run).await?
            {
                return Err(StorageError::Conflict(
                    "The run can no longer abstain.".into(),
                ));
            }
            let blocked = Blocked {
                code: &args.0,
                message: &args.1,
                bar: display_bar,
                role,
            };
            abstain_in_tx(t, tenant, &mut row, &blocked).await
        }
        .boxed()
    })
    .await
}

// ---------------------------------------------------------------------------------------------
// reads
// ---------------------------------------------------------------------------------------------

async fn dto(tx: &mut Tx<'_>, d: DecisionRow) -> Result<DecisionDto, StorageError> {
    let (mandate_name, planned_loss_allowance): (String, Decimal) = sqlx::query_as(
        "SELECT name, planned_loss_usd FROM desk.mandate_version
          WHERE tenant_id = desk.current_tenant() AND mandate_id = $1 AND revision = $2",
    )
    .bind(d.mandate_id.as_uuid())
    .bind(d.mandate_revision)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("mandate revision"))?;
    let amendment = amendment(tx, d.decision_id).await?;
    let effective = effective_terms(tx, &d).await?;
    let gate_message = if d.status == DecisionStatus::PendingApproval {
        let mandate = current_mandate(tx, d.mandate_id, d.run_id).await?;
        let authority = gate_authority(d.authority, mandate.authority);
        gate(&mandate, authority, &Exposure::from(&d)).map(|(_, m)| m)
    } else {
        d.gate_message
    };
    let p = &d.proposal;
    let review = ReviewDto {
        headline: format!(
            "Buy {} {} · Limit {}",
            p.quantity,
            p.symbol,
            usd(p.limit_price)
        ),
        mandate_name,
        cash_reservation: p.cash_reservation,
        planned_loss_allowance,
        // After approval the review follows the terms in force (A §4.2).
        stop_trigger: effective.stop_trigger,
        modeled_gap_loss: effective.stress_loss,
        expected_model_cost: p.expected_model_cost,
    };
    Ok(DecisionDto {
        decision_id: d.decision_id,
        run_id: d.run_id,
        status: d.status,
        authority: d.authority,
        proposal_digest: d.digest,
        expires_at: d.expires_at,
        gate_message,
        review,
        proposal: d.proposal,
        amendment,
        effective: Some(effective),
    })
}

/// `gate_message` is re-evaluated on read.
pub async fn get_decision(tx: &mut Tx<'_>, id: DecisionId) -> Result<DecisionDto, StorageError> {
    let row = load_decision(tx, id, false).await?;
    dto(tx, row).await
}

/// Clock control exists for simulated sessions only: 404 for an unknown run, 409 for wall clock.
pub async fn require_simulated_run(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
) -> Result<(), StorageError> {
    let mut t = tx::scoped_read(pool, tenant).await?;
    if load_run(&mut t, run).await?.simulated {
        Ok(())
    } else {
        Err(api(
            ErrorCode::Conflict,
            "Clock control applies to simulated sessions only.",
        ))
    }
}

// ---------------------------------------------------------------------------------------------
// decline
// ---------------------------------------------------------------------------------------------

async fn decline_in_tx(
    tx: &mut Tx<'_>,
    p: &PrincipalCtx,
    id: DecisionId,
    key: &str,
    reason: Option<&str>,
) -> Result<DispositionDto, StorageError> {
    let scope = format!("POST /v1/decisions/{id}/decline");
    let hash = idempotency::request_hash(&json!({ "reason": reason }));
    if let Some(mut prior) = replay::<DispositionDto>(tx, &scope, key, &hash).await? {
        prior.replayed = true;
        return Ok(prior);
    }
    let head = load_decision(tx, id, false).await?;
    lock_admission(tx, head.account_id, head.mandate_id).await?;
    let decision = load_decision(tx, id, true).await?;
    let mut run = lock_run(tx, decision.run_id).await?;
    let mut result = DispositionDto {
        decision_id: id,
        disposition: DispositionKind::Declined,
        run_status: RunStatus::Declined,
        intent_id: None,
        replayed: false,
    };
    match decision.status {
        DecisionStatus::Declined => {
            result.run_status = run.status;
            result.replayed = true;
        }
        DecisionStatus::PendingApproval | DecisionStatus::Expired if !run.status.is_terminal() => {
            sqlx::query(
                "UPDATE desk.decision SET status = 'declined', decided_at = now(), decided_by = $2
                  WHERE tenant_id = desk.current_tenant() AND decision_id = $1",
            )
            .bind(id.as_uuid())
            .bind(p.user.map(|u| u.as_uuid()))
            .execute(&mut **tx)
            .await?;
            sqlx::query(
                "INSERT INTO desk.approval (tenant_id, approval_id, decision_id, account_id,
                   environment, actor_user_id, proposal_digest, expires_at, disposition)
                 VALUES ($1,$2,$3,$4,$5::desk.environment,$6,$7,$8,'declined')",
            )
            .bind(p.tenant.as_uuid())
            .bind(Uuid::new_v4())
            .bind(id.as_uuid())
            .bind(decision.account_id.as_uuid())
            .bind(decision.environment.as_str())
            .bind(p.user.map(|u| u.as_uuid()))
            .bind(&decision.digest)
            .bind(decision.expires_at)
            .execute(&mut **tx)
            .await?;
            set_run_terminal(tx, run.run_id, RunStatus::Declined, DECLINED_REASON, None).await?;
            let template = tape_template(&run, "approval.declined")?;
            let bar = template.bar.unwrap_or(10);
            end_clock(tx, p.tenant, &mut run, bar).await?;
            let mut ev = account_event(
                &run,
                Some(id),
                EventType::ApprovalDeclined,
                id,
                template.detail.clone(),
                json!({ "decision_id": id, "reason": reason }),
            );
            if run.simulated {
                ev.occurred_at = bar_time(run.session_start, bar);
            }
            ev.display = Some(TapeDisplay {
                bar,
                role: template.role,
                kind: template.kind,
                title: template.title,
                detail: template.detail,
                qty: 0,
                price: Decimal::ZERO,
            });
            ev.tape = true;
            trace::append(tx, p.tenant, ev).await?;
            activity::log(
                tx,
                p.tenant,
                "Execution",
                &format!("{} · Declined", run.display_id),
                Utc::now(),
                Some(run.environment),
            )
            .await?;
            settlement::settle_receipt(tx, p.tenant, run.run_id).await?;
            // The baseline variant has no research graph to resume.
            if decision.authority == DecisionAuthority::ApprovalRequired
                && run.variant != RunVariant::Baseline
            {
                enqueue_resume(tx, p.tenant, run.run_id, id, "declined").await?;
            }
        }
        status => {
            return Err(StorageError::Conflict(format!(
                "A {status} decision cannot be declined."
            )))
        }
    }
    idempotency::store(tx, p.tenant, &scope, key, &hash, 200, &to_json(&result)?).await?;
    Ok(result)
}

/// Resumes the interrupted research graph. A requoted decision resumes under its own key.
pub(crate) async fn enqueue_resume(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
    decision: DecisionId,
    disposition: &str,
) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT INTO desk.research_job (tenant_id, run_id, kind, dedupe_key, payload)
         VALUES ($1,$2,'run.resume',$3,$4) ON CONFLICT DO NOTHING",
    )
    .bind(tenant.as_uuid())
    .bind(run.as_uuid())
    .bind(format!("resume:{decision}"))
    .bind(json!({ "disposition": disposition }))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn decline(
    pool: &PgPool,
    p: &PrincipalCtx,
    id: DecisionId,
    idem_key: &str,
    reason: Option<String>,
) -> Result<DispositionDto, StorageError> {
    let (p, args) = (*p, Arc::new((idem_key.to_string(), reason)));
    tx::with_retry(pool, p.tenant, move |t| {
        let args = args.clone();
        async move { decline_in_tx(t, &p, id, &args.0, args.1.as_deref()).await }.boxed()
    })
    .await
}

// ---------------------------------------------------------------------------------------------
// requote
// ---------------------------------------------------------------------------------------------

/// The original trade re-sized and re-gated on current state, decided at `cutoff`.
/// A failed gate is the contract's POLICY_REJECTED error.
pub(crate) fn requoted_proposal(
    fx: &SessionFixture,
    manifest: &StrategyManifest,
    server: &Recomputed,
    mandate: &CurrentMandate,
    original: &DecisionRow,
    cutoff: DateTime<Utc>,
) -> Result<Proposal, StorageError> {
    let Some((input, sizing)) = &server.assessment.sizing else {
        return Err(server.refusal());
    };
    let same_trade = server.selected.as_ref().is_some_and(|(i, v)| {
        *i == original.proposal.instrument_id && *v == original.proposal.strategy_version
    });
    if !same_trade {
        return Err(StorageError::Conflict(
            "The scorer no longer selects this trade. Start a new run.".into(),
        ));
    }
    let decided_at = cutoff.max(original.proposal.decided_at).trunc_subsecs(6);
    let proposal = Proposal {
        mandate_revision: mandate.revision,
        policy_digest: mandate.policy_digest.clone(),
        quantity: sizing.quantity,
        limit_price: input.entry_limit,
        stop_trigger: input.stop_trigger,
        fee_reserve: input.fee_reserve,
        cash_reservation: sizing.cash_reservation,
        planned_loss: sizing.planned_loss_at_stop,
        stress_exit_price: input.stress_exit_price,
        stress_loss: sizing.stress_loss,
        expected_model_cost: input.expected_model_cost,
        strategy_digest: manifest.content_digest.clone(),
        exit_policy: manifest.exit_policy.clone(),
        decided_at,
        expires_at: decided_at + Duration::seconds(fx.decision.expires_after_seconds),
        ..original.proposal.clone()
    };
    let authority = gate_authority(original.authority, mandate.authority);
    match gate(mandate, authority, &Exposure::from(&proposal)) {
        Some((code, message)) => Err(StorageError::Api(ApiError::policy(code, message))),
        None => Ok(proposal),
    }
}

/// Freezes (or reuses) the snapshot at `cutoff` and pins it in the proposal.
async fn pin_snapshot(
    tx: &mut Tx<'_>,
    fx: &SessionFixture,
    proposal: &mut Proposal,
) -> Result<(), StorageError> {
    // Only the fixture's own versions are pinned (A §5.4.1), as at run start.
    let scope: Vec<String> = research::fixture_versions(fx).into_iter().collect();
    let versions: Vec<(String, String)> = sqlx::query_as(&format!(
        "SELECT strategy_version_id, content_digest FROM desk.strategy_version
          WHERE {} AND strategy_version_id = ANY($1) ORDER BY strategy_version_id",
        research::FIXTURE_VERSIONS
    ))
    .bind(&scope)
    .fetch_all(&mut **tx)
    .await?;
    let fresh = market::freeze(fx, proposal.decided_at.trunc_subsecs(0), &versions);
    sqlx::query(
        "INSERT INTO desk.snapshot (snapshot_id, session_id, as_of, manifest, digest)
         VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
    )
    .bind(&fresh.snapshot_id)
    .bind(&fresh.session_id)
    .bind(fresh.as_of)
    .bind(to_json(&fresh)?)
    .bind(&fresh.digest)
    .execute(&mut **tx)
    .await?;
    // The stored snapshot is authoritative.
    let stored: Value =
        sqlx::query_scalar("SELECT manifest FROM desk.snapshot WHERE snapshot_id = $1")
            .bind(&fresh.snapshot_id)
            .fetch_one(&mut **tx)
            .await?;
    let stored: market::SnapshotManifest =
        serde_json::from_value(stored).map_err(|e| invalid(format!("snapshot manifest: {e}")))?;
    // Cite what the new snapshot confirms about the instrument (as the proposal builder does):
    // a revised source replaces the one the original decision cited.
    proposal.evidence_refs =
        CitableEvidence::fixture(fx, Some(&stored), &proposal.instrument_id).allowed;
    if proposal.evidence_refs.is_empty() {
        return Err(api(
            ErrorCode::PolicyRejected,
            "The current snapshot confirms no release for this instrument.",
        ));
    }
    proposal.snapshot_id = stored.snapshot_id;
    proposal.snapshot_digest = stored.digest;
    Ok(())
}

async fn requote_in_tx(
    tx: &mut Tx<'_>,
    p: &PrincipalCtx,
    id: DecisionId,
    key: &str,
    data: &[(FixtureId, SessionFixture)],
) -> Result<DecisionDto, StorageError> {
    let scope = format!("POST /v1/decisions/{id}/requote");
    let hash = idempotency::request_hash(&json!({}));
    if let Some(prior) = replay::<DecisionDto>(tx, &scope, key, &hash).await? {
        return Ok(prior);
    }
    let head = load_decision(tx, id, false).await?;
    lock_admission(tx, head.account_id, head.mandate_id).await?;
    let original = load_decision(tx, id, true).await?;
    let run = lock_run(tx, original.run_id).await?;
    if !matches!(
        original.status,
        DecisionStatus::PendingApproval | DecisionStatus::Expired
    ) || run.status.is_terminal()
    {
        return Err(StorageError::Conflict(format!(
            "A {} decision cannot be requoted.",
            original.status
        )));
    }
    if run.is_market() {
        return Err(api(
            ErrorCode::Conflict,
            "A Market run's decision is not requoted: start a new Market run.",
        ));
    }
    let fx = data
        .iter()
        .find(|(f, _)| Some(*f) == run.fixture)
        .map(|(_, fx)| fx)
        .ok_or(StorageError::NotFound("fixture session"))?;
    let mandate = current_mandate(tx, original.mandate_id, run.run_id).await?;
    let manifest = load_manifest(tx, &original.proposal.strategy_version).await?;
    let server = recompute(tx, fx, &mandate, original.proposal.variant).await?;
    let mut proposal = requoted_proposal(fx, &manifest, &server, &mandate, &original, run.now())?;
    pin_snapshot(tx, fx, &mut proposal).await?;
    // A requote at the same instant with the same terms still is a new decision.
    let digest = loop {
        let digest = canonical_digest(&proposal);
        let taken: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM desk.decision
              WHERE tenant_id = desk.current_tenant() AND proposal_digest = $1)",
        )
        .bind(&digest)
        .fetch_one(&mut **tx)
        .await?;
        if !taken {
            break digest;
        }
        proposal.decided_at += Duration::milliseconds(1);
        proposal.expires_at += Duration::milliseconds(1);
    };
    let next = DecisionRow {
        decision_id: DecisionId::new_v4(),
        mandate_revision: mandate.revision,
        expires_at: proposal.expires_at,
        proposal,
        digest,
        // The user inspects a requoted decision, whatever authorised the original.
        authority: DecisionAuthority::ApprovalRequired,
        status: DecisionStatus::PendingApproval,
        gate_message: None,
        priced_at: None,
        ..original.clone()
    };
    insert_decision(tx, p.tenant, &next, Utc::now()).await?;
    sqlx::query(
        "UPDATE desk.decision SET status = 'superseded', superseded_by = $2, decided_at = now(),
                decided_by = $3
          WHERE tenant_id = desk.current_tenant() AND decision_id = $1",
    )
    .bind(id.as_uuid())
    .bind(next.decision_id.as_uuid())
    .bind(p.user.map(|u| u.as_uuid()))
    .execute(&mut **tx)
    .await?;
    trace::append(tx, p.tenant, approval_requested(&run, &next)).await?;
    set_awaiting(tx, run.run_id, Some("approval")).await?;
    // One Execution row for the new decision (a replay returns above).
    let name = crate::workspace::actor_name(tx, p.user).await?;
    let prefix = if run.environment == Environment::Live {
        "Live · "
    } else {
        ""
    };
    crate::workspace::log_by(
        tx,
        p.tenant,
        "Execution",
        &format!("{prefix}{} · Requoted by {name}", run.display_id),
        Some(run.environment),
        &name,
    )
    .await?;
    let body = dto(tx, next).await?;
    idempotency::store(tx, p.tenant, &scope, key, &hash, 201, &to_json(&body)?).await?;
    Ok(body)
}

pub async fn requote(
    pool: &PgPool,
    p: &PrincipalCtx,
    id: DecisionId,
    idem_key: &str,
    fixtures_dir: &Path,
) -> Result<DecisionDto, StorageError> {
    // File reads happen before the transaction: nothing blocks while it is open. Only the run's
    // own fixture is read (a Market run has none; `requote_in_tx` refuses it before any use).
    let run_fixture = tx::with_retry(pool, p.tenant, move |t| {
        async move {
            let d = load_decision(t, id, false).await?;
            Ok(load_run(t, d.run_id).await?.fixture)
        }
        .boxed()
    })
    .await?;
    let mut data = Vec::new();
    if let Some(fixture) = run_fixture {
        let fx = market::load_by_id(fixtures_dir, fixture).map_err(|e| invalid(e.to_string()))?;
        data.push((fixture, fx));
    }
    let (p, args) = (*p, Arc::new((idem_key.to_string(), data)));
    record_loss_state(pool, p.tenant, id).await?;
    tx::with_retry(pool, p.tenant, move |t| {
        let args = args.clone();
        async move { requote_in_tx(t, &p, id, &args.0, &args.1).await }.boxed()
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions_native_protection_requires_a_capable_adapter() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../strategies");
        let manifests = strategy::load_manifests(&dir).expect("manifests");
        let manifest = manifests
            .iter()
            .find(|m| m.strategy_version_id == "event-continuation@3")
            .expect("fixture strategy");
        let mut caps =
            brokers::capabilities_for(domain::enums::GatewayKind::Simulator, Environment::Paper);
        assert!(native_protection(manifest, &caps).is_ok());
        caps.native_stop = false;
        let Err(StorageError::Api(e)) = native_protection(manifest, &caps) else {
            panic!("expected a policy rejection");
        };
        assert_eq!(e.code, ErrorCode::PolicyRejected);
        assert_eq!(e.message, NATIVE_PROTECTION_MESSAGE);
    }

    fn refs(r: &[&str]) -> Vec<String> {
        r.iter().map(|r| r.to_string()).collect()
    }

    /// R-F F7, Market: a proposal cites only the news refs its run's snapshot pinned.
    #[test]
    fn decisions_market_evidence_is_a_subset_of_the_run_snapshot() {
        let seen = CitableEvidence::market(refs(&["N-1", "N-2"]));
        assert!(seen.admits(&refs(&["N-1", "N-2"])));
        assert!(seen.admits(&refs(&["N-2"])));
        assert!(!seen.admits(&refs(&["N-3"])));
        assert!(!seen.admits(&refs(&["N-1", "N-3"])));
        assert!(!seen.admits(&[]), "a snapshot with news is cited");
        // A run that saw no news pins none: the server-built proposal cites nothing.
        let quiet = CitableEvidence::market(Vec::new());
        assert!(quiet.admits(&[]));
        assert!(!quiet.admits(&refs(&["N-1"])));
    }

    /// R-F F7, fixture: only confirmed releases about the instrument in the pinned snapshot.
    #[test]
    fn decisions_fixture_evidence_is_the_confirmed_releases_of_the_snapshot() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
        let fx = market::load_by_id(&fixtures, domain::enums::FixtureId::EarningsSession)
            .expect("fixture");
        let snap = market::freeze(&fx, fx.decision_cutoff, &[]);
        let kite = CitableEvidence::fixture(&fx, Some(&snap), "SYN:KITE");
        assert_eq!(kite.allowed, ["E-14@1"]);
        assert!(kite.admits(&refs(&["E-14@1"])));
        for bad in [
            &[][..],
            &["E-14S1@1"],
            &["E-90@1"],
            &["E-14@2"],
            &["E-14@1", "X"],
        ] {
            assert!(!kite.admits(&refs(bad)), "{bad:?}");
        }
        // No snapshot, or another instrument: nothing can be cited, so nothing is admitted.
        assert!(!CitableEvidence::fixture(&fx, None, "SYN:KITE").admits(&refs(&["E-14@1"])));
        let other = CitableEvidence::fixture(&fx, Some(&snap), "SYN:NONE");
        assert!(other.allowed.is_empty() && !other.admits(&[]));
    }
}
