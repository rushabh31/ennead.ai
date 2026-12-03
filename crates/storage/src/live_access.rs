//! Owner: task BE-LIVE. Live access: the five steps a human completes before the live account may
//! take new risk, the GO LIVE unlock, revoke and expiry, and the facts every live gate reads.
//!
//! Only a human session may change live access: every mutator takes the acting `UserId`, checked
//! against the tenant's users, and the worker and research roles cannot write the tables (0009).
//! Failing closed: anything missing or unreadable reads as "not ready" (`LIVE_DISABLED`).
//! `now` is always wall clock and always a parameter; the operator flag is always a parameter.
use crate::tx::{self, Tx};
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::enums::{Environment, GateCode};
use domain::error::{ApiError, ErrorCode};
use domain::ids::{AccountId, ConnectionId, IntentId, TenantId, UserId};
use domain::live::{
    self, ExpiryChoice, LiveAction, LiveAuthority, LiveConnection, LiveFacts, LiveLimits, LiveMode,
    LiveRefusal, OutgoingCommand, RunSource, UNLOCK_PHRASE,
};
use domain::money::fmt2;
use futures::FutureExt;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Live base URL stored on a live Alpaca connection.
pub const ALPACA_LIVE_ENDPOINT: &str = "https://api.alpaca.markets";
/// 409 of a step-1 change while the live account has positions, working orders or reservations.
pub const LIVE_EXPOSURE_MESSAGE: &str =
    "Close the live positions and working orders before changing the live broker connection.";
/// `desk.account.live_disabled_reason` of a locked live account.
pub const LOCKED_REASON: &str = "Live trading is locked.";

/// `LIVE_DISABLED` (403) with the refusal's message.
pub fn refused(r: LiveRefusal) -> StorageError {
    StorageError::Api(ApiError {
        gate: Some(GateCode::LiveDisabled),
        ..ApiError::new(ErrorCode::LiveDisabled, r.message())
    })
}

fn invalid(message: &str) -> StorageError {
    StorageError::Api(ApiError::new(ErrorCode::Validation, message))
}

fn conflict(message: impl Into<String>) -> StorageError {
    StorageError::Api(ApiError::new(ErrorCode::Conflict, message))
}

fn forbidden(message: &str) -> StorageError {
    StorageError::Api(ApiError::new(ErrorCode::Forbidden, message))
}

// ---------------------------------------------------------------------------------------------
// Views (proposed `GET /v1/live-access`).
// ---------------------------------------------------------------------------------------------

/// One of the five steps, tagged by `key`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "key", rename_all = "snake_case")]
pub enum LiveStep {
    Broker {
        done: bool,
        /// "Alpaca" | "Robinhood MCP"
        broker: Option<String>,
        alias: Option<String>,
        #[serde(rename = "ref")]
        credential_ref: Option<String>,
        summary: Option<String>,
    },
    PaperProof {
        done: bool,
        closed_trades: i64,
        /// Net contribution of those trades, 2 dp.
        net: String,
    },
    Limits {
        done: bool,
        capital: Option<String>,
        planned_loss: Option<String>,
        stress_limit: Option<String>,
        daily_loss: Option<String>,
    },
    Authority {
        done: bool,
        /// "review" | "auto"
        authority: Option<String>,
        expires_at: Option<DateTime<Utc>>,
        /// "session" | "7d" | "30d"
        expiry_choice: Option<String>,
    },
    Unlock {
        done: bool,
        unlocked_at: Option<DateTime<Utc>>,
    },
}

/// Proposed `LiveAccess` body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveAccessView {
    pub account_id: AccountId,
    /// `DESK_LIVE_TRADING=enabled` on the API process.
    pub operator_enabled: bool,
    pub steps: Vec<LiveStep>,
    pub unlocked: bool,
    /// Conditions (a)-(d), evaluated now. Entries additionally need a market-data run.
    pub live_ready: bool,
    pub blocked_reason: Option<String>,
    /// Wall-clock end of the stored live authority, expired or not.
    pub authority_expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    /// Whether "Revoke live authority" applies: a live access row with any unlock, authority or
    /// broker choice exists (also after expiry). Revoking is always allowed; this only tells the
    /// UI not to disable the button (R1-13).
    pub revocable: bool,
    pub revision: i32,
    /// Read-only summary of the newest GO LIVE baseline (`LiveAccess.baseline`, live-readiness
    /// W0); absent until one is recorded. P2 fills it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<crate::live_baseline::LiveBaselineSummary>,
}

/// Step 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperProof {
    pub closed_trades: i64,
    pub net: Decimal,
}

impl PaperProof {
    pub fn done(&self) -> bool {
        self.closed_trades > 0
    }
}

/// Step 1 choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LiveBroker {
    #[serde(rename = "Alpaca")]
    Alpaca,
    #[serde(rename = "Robinhood MCP")]
    RobinhoodMcp,
}

/// Proposed `PUT /v1/live-access/broker` body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrokerInput {
    pub broker: LiveBroker,
    pub alias: String,
    #[serde(rename = "ref")]
    pub credential_ref: String,
}

/// What the unlock read from the broker just before (`read_account` of the live venue). The live
/// opening cash comes only from here, never from a typed value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerReading {
    /// The venue's account id; becomes the connection's `external_account_ref`.
    pub broker_account_ref: String,
    pub cash: Decimal,
    /// Every position of the venue account (`GET /v2/positions`), venue symbols as reported;
    /// becomes the GO LIVE baseline (`crate::live_baseline`). Live-readiness W0 adds the field;
    /// P4 fills it from the broker read and P2 stores it. Empty until then.
    pub positions: Vec<crate::live_baseline::BaselinePosition>,
}

// ---------------------------------------------------------------------------------------------
// Reads.
// ---------------------------------------------------------------------------------------------

/// The tenant's live account (standard, not evaluation).
pub async fn live_account(tx: &mut Tx<'_>) -> Result<AccountId, StorageError> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "SELECT account_id FROM desk.account
          WHERE tenant_id = desk.current_tenant() AND environment = 'live'
            AND account_kind = 'standard'
          ORDER BY created_at, account_id LIMIT 1",
    )
    .fetch_optional(&mut **tx)
    .await?;
    id.map(AccountId::from_uuid)
        .ok_or(StorageError::NotFound("live account"))
}

/// Step 2: closed paper runs of this tenant whose latest receipt is final, reconciled and flat.
/// Exploration-lane runs never count.
pub async fn paper_proof(tx: &mut Tx<'_>) -> Result<PaperProof, StorageError> {
    let (count, net): (i64, Option<Decimal>) = sqlx::query_as(
        "SELECT count(*), sum((r.body->>'net_contribution')::numeric)
           FROM desk.workflow_run w
           JOIN LATERAL (
                SELECT status, trade_id, body FROM desk.receipt_revision rr
                 WHERE rr.tenant_id = w.tenant_id AND rr.run_id = w.run_id
                 ORDER BY revision DESC LIMIT 1) r ON true
          WHERE w.tenant_id = desk.current_tenant() AND w.environment = 'paper'
            -- Finding edge 7 (X-1): an exploration run is never evidence.
            AND w.lane = 'standard'
            AND w.status = 'Closed' AND r.status = 'final' AND r.trade_id IS NOT NULL
            AND r.body->>'reconciled_at' IS NOT NULL
            AND coalesce((r.body->>'open_quantity')::numeric, 0) = 0
            AND (r.body->>'net_contribution') ~ '^-?[0-9]+(\\.[0-9]+)?$'
            -- A Market run counts only as a closed trade executed on Alpaca paper (its receipt
            -- goes final without an outcome review; never a simulator fill or an abstention).
            AND (w.run_source IS DISTINCT FROM 'market'
                 OR (r.body->>'receipt_kind' = 'trade'
                     AND r.body->>'execution_source' = 'alpaca_paper'))",
    )
    .fetch_one(&mut **tx)
    .await?;
    Ok(PaperProof {
        closed_trades: count,
        net: net.unwrap_or_default(),
    })
}

/// The stored live access row, if any.
#[derive(Debug, Clone, Default)]
struct Row0 {
    connection: Option<(Uuid, LiveConnection)>,
    limits: Option<LiveLimits>,
    authority: Option<LiveAuthority>,
    expiry_choice: Option<ExpiryChoice>,
    authority_expires_at: Option<DateTime<Utc>>,
    unlocked_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
    revision: i32,
}

async fn load(tx: &mut Tx<'_>, account: AccountId) -> Result<Option<Row0>, StorageError> {
    let row = sqlx::query(
        "SELECT l.connection_id, l.capital_usd, l.planned_loss_usd, l.stress_limit_usd,
                l.daily_loss_usd, l.authority, l.expiry_choice, l.authority_expires_at,
                l.unlocked_at, l.revoked_at, l.revision,
                c.broker, c.environment::text AS c_env, c.support_status, c.alias, c.credential_ref
           FROM desk.live_access l
           LEFT JOIN desk.broker_connection c
             ON c.tenant_id = l.tenant_id AND c.connection_id = l.connection_id
            AND c.account_id = l.account_id
          WHERE l.tenant_id = desk.current_tenant() AND l.account_id = $1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let Some(r) = row else {
        return Ok(None);
    };
    let connection = match (
        r.try_get::<Option<Uuid>, _>("connection_id")?,
        r.try_get::<Option<String>, _>("broker")?,
    ) {
        (Some(id), Some(broker)) => {
            let env: String = r.try_get("c_env")?;
            let status: String = r.try_get("support_status")?;
            Some((
                id,
                LiveConnection {
                    broker,
                    environment: env.parse()?,
                    withdrawn: status == "withdrawn",
                    alias: r.try_get("alias")?,
                    credential_ref: r.try_get("credential_ref")?,
                },
            ))
        }
        _ => None,
    };
    let limits = match (
        r.try_get::<Option<Decimal>, _>("capital_usd")?,
        r.try_get::<Option<Decimal>, _>("planned_loss_usd")?,
        r.try_get::<Option<Decimal>, _>("stress_limit_usd")?,
        r.try_get::<Option<Decimal>, _>("daily_loss_usd")?,
    ) {
        (Some(capital), Some(planned_loss), Some(stress_limit), Some(daily_loss)) => {
            Some(LiveLimits {
                capital,
                planned_loss,
                stress_limit,
                daily_loss,
            })
        }
        _ => None,
    };
    let authority = r
        .try_get::<Option<String>, _>("authority")?
        .map(|a| a.parse())
        .transpose()?;
    let expiry_choice = r
        .try_get::<Option<String>, _>("expiry_choice")?
        .map(|a| a.parse())
        .transpose()?;
    Ok(Some(Row0 {
        connection,
        limits,
        authority,
        expiry_choice,
        authority_expires_at: r.try_get("authority_expires_at")?,
        unlocked_at: r.try_get("unlocked_at")?,
        revoked_at: r.try_get("revoked_at")?,
        revision: r.try_get("revision")?,
    }))
}

/// Everything the pure gate needs about `account`. A missing row, a missing account or another
/// environment yields facts that refuse.
pub async fn facts(
    tx: &mut Tx<'_>,
    account: AccountId,
    operator_enabled: bool,
) -> Result<LiveFacts, StorageError> {
    let acct: Option<(String, bool)> = sqlx::query_as(
        "SELECT environment::text, entry_enabled FROM desk.account
          WHERE tenant_id = desk.current_tenant() AND account_id = $1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let Some((env, entry_enabled)) = acct else {
        return Ok(LiveFacts {
            operator_enabled,
            ..LiveFacts::default()
        });
    };
    let environment: Environment = env.parse()?;
    let row = if environment == Environment::Live {
        load(tx, account).await?.unwrap_or_default()
    } else {
        Row0::default()
    };
    let live_exposure = environment == Environment::Live && live_exposure(tx, account).await?;
    Ok(LiveFacts {
        operator_enabled,
        account_environment: Some(environment),
        account_entry_enabled: entry_enabled,
        connection: row.connection.map(|(_, c)| c),
        paper_proof: paper_proof(tx).await?.done(),
        limits: row.limits,
        authority: row.authority,
        authority_expires_at: row.authority_expires_at,
        unlocked_at: row.unlocked_at,
        revoked_at: row.revoked_at,
        live_exposure,
    })
}

/// Refuses a live entry with `LIVE_DISABLED` unless every condition holds. Read errors propagate
/// (the caller refuses).
pub async fn check_entry(
    tx: &mut Tx<'_>,
    account: AccountId,
    operator_enabled: bool,
    now: DateTime<Utc>,
    run_source: RunSource,
    automatic: bool,
) -> Result<(), StorageError> {
    let f = facts(tx, account, operator_enabled).await?;
    let action = LiveAction::Entry {
        run_source,
        automatic,
    };
    live::live_gate(&f, action, now).map_err(refused)?;
    entry_guards(tx, account).await
}

/// `LIVE_DISABLED` messages of the live-readiness entry guards (`contracts/test-vectors/
/// live-access.json#readiness.messages`).
pub mod guard_message {
    pub const VENUE_UNREADABLE: &str =
        "Live entries are paused: the live broker could not be read. Stops and exits still route.";
    pub const UNPROTECTED_POSITION: &str = "Live entries are paused: a live position has no protective stop at the broker. Stops and exits still route.";
    pub const CALIBRATION_UNKNOWN: &str =
        "Live entries are paused: the run's calibration could not be checked. Stops and exits still route.";
    pub const LIVE_BASELINE_DRIFT: &str = "Live entries are paused: the live broker account no longer matches what it held at GO LIVE. Stops and exits still route.";
}

fn guard_refusal(message: &str) -> StorageError {
    StorageError::Api(ApiError {
        gate: Some(GateCode::LiveDisabled),
        ..ApiError::new(ErrorCode::LiveDisabled, message)
    })
}

/// The live-readiness guards of a live ENTRY (never an exit, stop, cancel or flatten): the live
/// venue could not be read (`venue_health`, or its open break), a live position has no protective
/// stop past the two-readings grace, or the venue account drifted from its GO LIVE baseline.
/// Each refuses `LIVE_DISABLED`. A missing `venue_health` row is a venue not read yet and refuses
/// nothing (the gate itself is unchanged); a read error propagates, so the entry is refused. These
/// narrow the gate and never widen it.
pub async fn entry_guards(tx: &mut Tx<'_>, account: AccountId) -> Result<(), StorageError> {
    entry_guards_at(tx, account, None).await
}

/// How fresh the live venue read must be for an entry: `now` (the caller's wall clock) and the
/// bound, `2 x DESK_RECONCILE_SECS` (LS2-2).
#[derive(Debug, Clone, Copy)]
pub struct VenueFreshness {
    pub now: DateTime<Utc>,
    pub max_age: std::time::Duration,
}

/// [`entry_guards`] with the venue read freshness (LS2-2): with `fresh` given, a `venue_health`
/// row whose last successful read is older than the bound (or that never had one), and a missing
/// row, refuse `LIVE_DISABLED` (fail closed). Without it the behaviour is [`entry_guards`]'s.
pub async fn entry_guards_fresh(
    tx: &mut Tx<'_>,
    account: AccountId,
    fresh: VenueFreshness,
) -> Result<(), StorageError> {
    entry_guards_at(tx, account, Some(fresh)).await
}

async fn entry_guards_at(
    tx: &mut Tx<'_>,
    account: AccountId,
    fresh: Option<VenueFreshness>,
) -> Result<(), StorageError> {
    let health = crate::venue_health::state_tx(tx, account).await?;
    if let Some(h) = &health {
        if h.unreadable() {
            return Err(guard_refusal(guard_message::VENUE_UNREADABLE));
        }
    }
    if let Some(f) = fresh {
        if !health.is_some_and(|h| h.fresh(f.now, f.max_age)) {
            return Err(guard_refusal(guard_message::VENUE_UNREADABLE));
        }
    }
    let kinds: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT kind FROM desk.reconciliation_break
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND status = 'open'
            AND severity = 'critical'
            AND kind IN ('venue_unreadable','unprotected_position','live_baseline_drift')",
    )
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let has = |k: &str| kinds.iter().any(|x| x == k);
    if has(live::break_kind::VENUE_UNREADABLE) {
        Err(guard_refusal(guard_message::VENUE_UNREADABLE))
    } else if has(live::break_kind::UNPROTECTED_POSITION) {
        Err(guard_refusal(guard_message::UNPROTECTED_POSITION))
    } else if has(live::break_kind::LIVE_BASELINE_DRIFT) {
        Err(guard_refusal(guard_message::LIVE_BASELINE_DRIFT))
    } else {
        Ok(())
    }
}

/// The `details.ref` of the `live_exposure_flag_off` warning.
pub const FLAG_OFF_REF: &str = "live:exposure_flag_off";

/// Keeps the warning break `live_exposure_flag_off`: open while the operator flag is off and the
/// live account holds exposure (exits-only), resolved otherwise. Informational only: it blocks
/// nothing and never changes a gate. For the account worker. Returns whether it is open now.
pub async fn note_exposure_flag_off(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    operator_enabled: bool,
) -> Result<bool, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move {
            let exposed = !operator_enabled && live_exposure(tx, account).await?;
            if exposed {
                crate::positions::open_break(
                    tx,
                    tenant,
                    account,
                    Environment::Live,
                    live::break_kind::LIVE_EXPOSURE_FLAG_OFF,
                    live::break_kind::WARNING,
                    FLAG_OFF_REF,
                    json!({ "problem": "The operator flag is off while the live account holds exposure: only exits route." }),
                )
                .await?;
            } else {
                crate::positions::resolve_break(
                    tx,
                    account,
                    live::break_kind::LIVE_EXPOSURE_FLAG_OFF,
                    FLAG_OFF_REF,
                    "the live flag is on or the account holds nothing",
                )
                .await?;
            }
            Ok(exposed)
        }
        .boxed()
    })
    .await
}

/// Refuses a live-account change that widens what the account may do (activating a live mandate,
/// resetting its loss latches) unless conditions (a)-(d) hold now.
pub async fn check_ready(
    tx: &mut Tx<'_>,
    account: AccountId,
    operator_enabled: bool,
    now: DateTime<Utc>,
) -> Result<(), StorageError> {
    let f = facts(tx, account, operator_enabled).await?;
    live::live_ready(&f, now).map_err(refused)
}

/// The facts an exit reads: the operator flag, the account row and its live exposure (which,
/// with the flag off, decides between [`LiveMode::ExitsOnly`] and [`LiveMode::Off`]: user
/// decision D3). An exit never reads the
/// step-1 connection (the shares sit at the venue of the intent's own `alpaca_live` gateway,
/// whatever step 1 says now: R1-1) nor the paper proof (a failed read of it must not strand a
/// position: R1-10).
pub async fn exit_facts(
    tx: &mut Tx<'_>,
    account: AccountId,
    operator_enabled: bool,
) -> Result<LiveFacts, StorageError> {
    let acct: Option<(String, bool)> = sqlx::query_as(
        "SELECT environment::text, entry_enabled FROM desk.account
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
          ORDER BY environment = 'live' DESC LIMIT 1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let mut f = LiveFacts {
        operator_enabled,
        ..LiveFacts::default()
    };
    if let Some((env, entry_enabled)) = acct {
        let environment: Environment = env.parse()?;
        f.account_environment = Some(environment);
        f.account_entry_enabled = entry_enabled;
        f.live_exposure = environment == Environment::Live && live_exposure(tx, account).await?;
    }
    Ok(f)
}

/// Refuses an exit, protective order, cancel or flatten on a live account unless the operator
/// flag is on or (user decision D3, [`LiveMode::ExitsOnly`]) the account has live exposure.
/// Authority expiry, revoke, the step-1 connection and the paper proof do not matter.
pub async fn check_exit(
    tx: &mut Tx<'_>,
    account: AccountId,
    operator_enabled: bool,
    now: DateTime<Utc>,
) -> Result<(), StorageError> {
    let f = exit_facts(tx, account, operator_enabled).await?;
    live::live_gate(&f, LiveAction::Exit, now).map_err(refused)
}

/// The worker's send-time check, in its own read transaction (never cached): `Ok(())` when the
/// claimed command of `intent` (an order of `action`) may go to Alpaca live now. The worker asks
/// only for intents of its own Alpaca live gateway. For an entry, `intent`'s own decision's
/// strategy version must pass [`check_strategy`] (V-2, review E): an intent that is missing, or
/// has no decision or no strategy version, refuses (fail closed), whatever its state. Exits never
/// read the strategy (`intent` is then only carried along).
///
/// Without the outgoing command this cannot bound an exit by the position, so in
/// [`LiveMode::ExitsOnly`] it refuses everything (fail closed): the worker uses
/// [`check_send_command`].
pub async fn check_send_intent(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    intent: IntentId,
    operator_enabled: bool,
    now: DateTime<Utc>,
    action: LiveAction,
) -> Result<(), StorageError> {
    check_send_command(
        pool,
        tenant,
        account,
        intent,
        operator_enabled,
        now,
        action,
        None,
    )
    .await
}

/// [`check_send_intent`] with the command as the venue will see it. In
/// [`LiveMode::ExitsOnly`] (flag off, live exposure: user decision D3) the command is also
/// bounded by the position, never by its intent's label ([`live::exits_only_allows`]): a cancel
/// passes, a buy never does, and a sell may not exceed the shares held net of the account's
/// other working sells of that instrument. `None` refuses in exits-only (fail closed). In
/// [`LiveMode::Full`] the command plays no part (behaviour as before).
#[allow(clippy::too_many_arguments)]
pub async fn check_send_command(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    intent: IntentId,
    operator_enabled: bool,
    now: DateTime<Utc>,
    action: LiveAction,
    command: Option<OutgoingCommand>,
) -> Result<(), StorageError> {
    check_send_command_fresh(
        pool,
        tenant,
        account,
        intent,
        operator_enabled,
        now,
        action,
        command,
        None,
    )
    .await
}

/// [`check_send_command`] with the venue read freshness bound of an ENTRY (LS2-2; exits never
/// read it) and, for a Market entry, the calibration pinned by the intent's run read again
/// (LS2-4): a revoke or suspend between T1 and send refuses the entry `LIVE_DISABLED`.
#[allow(clippy::too_many_arguments)]
pub async fn check_send_command_fresh(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    intent: IntentId,
    operator_enabled: bool,
    now: DateTime<Utc>,
    action: LiveAction,
    command: Option<OutgoingCommand>,
    fresh: Option<VenueFreshness>,
) -> Result<(), StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let (f, strategy) = match action {
        LiveAction::Exit => (
            exit_facts(&mut tx, account, operator_enabled).await?,
            Ok(()),
        ),
        LiveAction::Entry { .. } => {
            let f = facts(&mut tx, account, operator_enabled).await?;
            // V-2: the strategy approval is read again at send time, for entries only. A
            // withdrawn or digest-voided approval refuses an entry admitted while it held.
            let strategy = intent_entry_approved(&mut tx, account, intent).await?;
            // Live readiness: an unreadable venue, an unprotected position or a baseline drift
            // refuses an ENTRY here too (never an exit).
            let strategy = match strategy {
                Ok(()) => entry_guards_at(&mut tx, account, fresh).await,
                refused => refused,
            };
            // LS2-4: a Market entry's pinned calibration is checked again at send.
            let strategy = match (strategy, action) {
                (
                    Ok(()),
                    LiveAction::Entry {
                        run_source: RunSource::Market,
                        ..
                    },
                ) => pinned_at_send(&mut tx, account, intent, now).await,
                (other, _) => other,
            };
            (f, strategy)
        }
    };
    let exits_only = f.mode() == LiveMode::ExitsOnly;
    let position = match (exits_only, command) {
        (true, Some(c)) if !c.cancel => Some(exits_only_position(&mut tx, account, intent).await?),
        _ => None,
    };
    tx.commit().await?;
    live::live_gate(&f, action, now).map_err(refused)?;
    if exits_only {
        let command = command.ok_or_else(|| refused(LiveRefusal::ExitsOnlyEntry))?;
        let (held, other_sells) = position.unwrap_or((0, 0));
        live::exits_only_allows(command, held, other_sells).map_err(refused)?;
    }
    strategy
}

/// LS2-4: [`crate::calibration::check_pinned`] for the run of `intent` against the live
/// environment, as of `now`. A Market entry whose intent names no run refuses (fail closed).
async fn pinned_at_send(
    tx: &mut Tx<'_>,
    account: AccountId,
    intent: IntentId,
    now: DateTime<Utc>,
) -> Result<(), StorageError> {
    let run: Option<uuid::Uuid> = sqlx::query_scalar(
        "SELECT COALESCE(i.run_id, d.run_id) FROM desk.order_intent i
           LEFT JOIN desk.decision d
             ON d.tenant_id = i.tenant_id AND d.decision_id = i.decision_id
          WHERE i.tenant_id = desk.current_tenant() AND i.account_id = $1 AND i.intent_id = $2",
    )
    .bind(account.as_uuid())
    .bind(intent.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    let Some(run) = run else {
        return Err(guard_refusal(guard_message::CALIBRATION_UNKNOWN));
    };
    match crate::calibration::check_pinned(
        tx,
        domain::ids::RunId::from_uuid(run),
        Environment::Live,
        now,
    )
    .await
    {
        Err(StorageError::Api(e)) if e.code == ErrorCode::LiveDisabled => Err(StorageError::Api(e)),
        other => other,
    }
}

/// Review E: the strategy check of one claimed entry, `intent` of `account`. No intent, no
/// decision or no strategy version refuses.
async fn intent_entry_approved(
    tx: &mut Tx<'_>,
    account: AccountId,
    intent: IntentId,
) -> Result<Result<(), StorageError>, StorageError> {
    let version: Option<String> = sqlx::query_scalar(
        "SELECT d.proposal->>'strategy_version' FROM desk.order_intent i
           JOIN desk.decision d ON d.tenant_id = i.tenant_id AND d.decision_id = i.decision_id
          WHERE i.tenant_id = desk.current_tenant() AND i.account_id = $1 AND i.intent_id = $2",
    )
    .bind(account.as_uuid())
    .bind(intent.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    let Some(version) = version else {
        return Ok(Err(strategy_refusal()));
    };
    match check_strategy(tx, &version).await {
        Ok(()) => Ok(Ok(())),
        Err(StorageError::Api(e)) if e.code == ErrorCode::LiveDisabled => {
            Ok(Err(StorageError::Api(e)))
        }
        Err(other) => Err(other),
    }
}

fn strategy_refusal() -> StorageError {
    StorageError::Api(ApiError {
        gate: Some(GateCode::LiveDisabled),
        ..ApiError::new(ErrorCode::LiveDisabled, STRATEGY_NOT_APPROVED)
    })
}

/// Refuses a live entry of `strategy_version` unless that version is `approved` and reviewed
/// (manifest `reviewer` present and not `unreviewed`), or a person of this tenant approved it at
/// its current digest (`strategy_approval`, FIX-APPROVE). A missing version refuses (R3-6).
///
/// Ennead_8 (rulings §11, the user's decision): the live strategy set is the market versions,
/// `event-continuation@6` added; a fixture-only version (no `market` run source, e.g.
/// `event-continuation@5` or `@3`) is never live, whatever its review state. This adds no path
/// around the live gate (a)-(d), which `check_entry` applies separately.
pub async fn check_strategy(tx: &mut Tx<'_>, strategy_version: &str) -> Result<(), StorageError> {
    // Overnight-paper design 10: a version that may hold overnight is never live, whatever its
    // approval. Fail closed: any `hold_overnight` other than an absent key or literal `false`, or
    // a session time stop, counts as overnight.
    let row: Option<(String, Option<String>, String, bool)> = sqlx::query_as(
        "SELECT status, manifest->>'reviewer', content_digest,
                COALESCE((manifest->'run_sources') ? 'market', false)
                AND COALESCE(manifest#>'{session_rules,hold_overnight}', 'false'::jsonb)
                    = 'false'::jsonb
                AND manifest#>'{relative_exit,time_stop_after_entry_sessions}' IS NULL
           FROM desk.strategy_version
          WHERE strategy_version_id = $1",
    )
    .bind(strategy_version)
    .fetch_optional(&mut **tx)
    .await?;
    let approved = match &row {
        None => false,
        Some((_, _, _, false)) => false,
        Some((status, reviewer, digest, true)) => {
            strategy_live_approved(Some((status.as_str(), reviewer.as_deref())))
                || crate::strategy_approval::tenant_approved(tx, strategy_version, status, digest)
                    .await?
        }
    };
    if approved {
        Ok(())
    } else {
        Err(strategy_refusal())
    }
}

/// `LIVE_DISABLED` message of an entry whose strategy version is not approved for live.
pub const STRATEGY_NOT_APPROVED: &str = "Live entries need an approved, reviewed strategy version.";

/// Whether `(status, reviewer)` of a strategy version allows live entries.
pub fn strategy_live_approved(row: Option<(&str, Option<&str>)>) -> bool {
    matches!(row, Some(("approved", Some(reviewer)))
        if !reviewer.trim().is_empty() && reviewer.trim() != "unreviewed")
}

/// Whether the live account holds anything at a venue or on its way to one: an open lot or
/// episode, an open order intent, a held reservation, or a live submission whose outcome is not
/// known (a dispatch attempt `in_flight`, or `unknown` while its order is not yet resolved to a
/// final state). This is the exposure of [`LiveMode::ExitsOnly`] (user decision D3).
pub async fn live_exposure(tx: &mut Tx<'_>, account: AccountId) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.lot
                         WHERE tenant_id = desk.current_tenant() AND account_id = $1
                           AND environment = 'live' AND quantity_open > 0)
             OR EXISTS (SELECT 1 FROM desk.position_episode
                         WHERE tenant_id = desk.current_tenant() AND account_id = $1
                           AND environment = 'live' AND state <> 'closed')
             OR EXISTS (SELECT 1 FROM desk.order_intent
                         WHERE tenant_id = desk.current_tenant() AND account_id = $1
                           AND environment = 'live'
                           AND state IN ('risk_accepted','ready','submitting','acknowledged',
                                         'partially_filled','cancel_pending','replace_pending',
                                         'submission_unknown'))
             OR EXISTS (SELECT 1 FROM desk.risk_reservation
                         WHERE tenant_id = desk.current_tenant() AND account_id = $1
                           AND environment = 'live' AND state = 'held')
             OR EXISTS (SELECT 1 FROM desk.dispatch_attempt a
                          JOIN desk.order_intent i
                            ON i.tenant_id = a.tenant_id AND i.account_id = a.account_id
                           AND i.environment = a.environment AND i.intent_id = a.intent_id
                         WHERE a.tenant_id = desk.current_tenant() AND a.account_id = $1
                           AND a.environment = 'live'
                           AND (a.outcome = 'in_flight'
                                OR (a.outcome = 'unknown'
                                    AND i.state NOT IN ('filled','rejected','expired','canceled'))))",
    )
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?)
}

/// LS2-3: whether the live worker must hold and sweep `account` whether or not it has work: its
/// live access is unlocked (and not revoked), or it holds live exposure (an open position, a
/// working or unsent order, a reservation). A read error propagates; the caller treats it as
/// "yes" (unknown is not "nothing").
pub async fn needs_service(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
) -> Result<bool, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let unlocked: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.live_access
                         WHERE tenant_id = desk.current_tenant() AND account_id = $1
                           AND unlocked_at IS NOT NULL AND revoked_at IS NULL)",
    )
    .bind(account.as_uuid())
    .fetch_one(&mut *tx)
    .await?;
    let needed = unlocked || live_exposure(&mut tx, account).await?;
    tx.commit().await?;
    Ok(needed)
}

/// The live mode of `account` now: the operator flag of this process and the account's live
/// exposure, read fresh in its own read transaction (never cached). A paper or missing account
/// has no live exposure. User decision D3 (2026-12-01).
pub async fn live_mode(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    operator_enabled: bool,
) -> Result<LiveMode, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let f = exit_facts(&mut tx, account, operator_enabled).await?;
    tx.commit().await?;
    Ok(f.mode())
}

/// `why` of the cancels an exits-only worker queues for working live entries.
pub const EXITS_ONLY: &str = "live trading is off: exits only";

/// [`LiveMode::ExitsOnly`]: queues the cancel of every unsent or working live entry of
/// `account` (as [`withdraw_live_entries`]), so that nothing but exits remains. For the worker,
/// which cannot write live access. Returns how many.
pub async fn withdraw_entries_exits_only(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
) -> Result<u64, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move { withdraw_live_entries(tx, tenant, account, EXITS_ONLY).await }.boxed()
    })
    .await
}

/// `why` of the cancels a stopping worker queues for the entries of the accounts it holds.
pub const WORKER_STOPPING: &str = "worker stopping";

/// A worker that stops (partly filled entry window): queues the cancel of every unsent or working
/// entry of `account` in `env` (the states of [`withdraw_live_entries`]: an unsent one is
/// cancelled locally and its reservation released; a working one gets a cancel at the venue),
/// with the neutral reason [`WORKER_STOPPING`]. Only entries: stops, exits and flatten are never
/// touched. Paper and live alike; it changes no live gate. Returns how many.
pub async fn withdraw_entries_worker_stopping(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
) -> Result<u64, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move { cancel_entries(tx, tenant, account, env, None, WORKER_STOPPING).await }.boxed()
    })
    .await
}

/// [`LiveMode::ExitsOnly`]: the shares the books hold of `intent`'s instrument on the live
/// `account`, and the leaves of the account's other working sells of it. A missing intent reads
/// as nothing held (a sell then refuses).
async fn exits_only_position(
    tx: &mut Tx<'_>,
    account: AccountId,
    intent: IntentId,
) -> Result<(i64, i64), StorageError> {
    let sql = format!(
        "WITH i AS (SELECT instrument_id FROM desk.order_intent
                     WHERE tenant_id = desk.current_tenant() AND account_id = $1
                       AND environment = 'live' AND intent_id = $2)
         SELECT COALESCE((SELECT SUM(e.held_qty) FROM desk.position_episode e, i
                           WHERE e.tenant_id = desk.current_tenant() AND e.account_id = $1
                             AND e.environment = 'live' AND e.instrument_id = i.instrument_id
                             AND e.state <> 'closed'), 0)::bigint,
                COALESCE((SELECT SUM(o.leaves_qty) FROM desk.order_intent o, i
                           WHERE o.tenant_id = desk.current_tenant() AND o.account_id = $1
                             AND o.environment = 'live' AND o.instrument_id = i.instrument_id
                             AND o.side = 'sell' AND o.state IN {}
                             AND o.intent_id <> $2), 0)::bigint",
        crate::positions::LIVE_STATES
    );
    Ok(sqlx::query_as(&sql)
        .bind(account.as_uuid())
        .bind(intent.as_uuid())
        .fetch_one(&mut **tx)
        .await?)
}

/// Live entry states a revoke, re-lock, expiry or unlock withdraws: not yet sent (cancelled
/// locally by the worker, reservation released) or working at the venue (cancel sent; a cancel
/// is an exit and still routes after revoke). `submitting` / `submission_unknown` are resolved by
/// the worker first (R1-9: a send already under way may still land).
const WITHDRAWN_ENTRY_STATES: [&str; 4] =
    ["risk_accepted", "ready", "acknowledged", "partially_filled"];

/// Queues the cancel of every live entry of `account` in a withdrawn state (state
/// `cancel_pending` plus a `cancel.requested` outbox row, as a user cancel does). Returns how
/// many. R1-4a / R1-4b.
pub(crate) async fn withdraw_live_entries(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    why: &str,
) -> Result<u64, StorageError> {
    cancel_live_entries(tx, tenant, account, None, why).await
}

/// [`withdraw_live_entries`] limited to the intents in `only` when given.
async fn cancel_live_entries(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    only: Option<&[Uuid]>,
    why: &str,
) -> Result<u64, StorageError> {
    cancel_entries(tx, tenant, account, Environment::Live, only, why).await
}

/// Queues the cancel of the entries of `account` in `env` that are in a withdrawn state, limited
/// to the intents in `only` when given.
async fn cancel_entries(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    only: Option<&[Uuid]>,
    why: &str,
) -> Result<u64, StorageError> {
    let states: Vec<String> = WITHDRAWN_ENTRY_STATES
        .iter()
        .map(|s| s.to_string())
        .collect();
    let rows: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "UPDATE desk.order_intent SET state = 'cancel_pending', updated_at = now()
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
            AND environment = $4::desk.environment
            AND kind = 'entry' AND state = ANY($2)
            AND ($3::uuid[] IS NULL OR intent_id = ANY($3))
          RETURNING intent_id, run_id",
    )
    .bind(account.as_uuid())
    .bind(&states)
    .bind(only.map(<[Uuid]>::to_vec))
    .bind(env.as_str())
    .fetch_all(&mut **tx)
    .await?;
    for (intent, run) in &rows {
        sqlx::query(
            "INSERT INTO desk.outbox (tenant_id, account_id, environment, intent_id, event_type)
             VALUES ($1,$2,$4::desk.environment,$3,'cancel.requested')
             ON CONFLICT (tenant_id, account_id, environment, intent_id, event_type)
             DO UPDATE SET published_at = NULL, lease_owner = NULL, lease_epoch = NULL,
                           lease_expires_at = NULL, seq = DEFAULT",
        )
        .bind(tenant.as_uuid())
        .bind(account.as_uuid())
        .bind(intent)
        .bind(env.as_str())
        .execute(&mut **tx)
        .await?;
        if let Some(run) = run {
            let row = crate::decisions::load_run(tx, domain::ids::RunId::from_uuid(*run)).await?;
            let ev = crate::decisions::account_event(
                &row,
                None,
                domain::events::EventType::OrderCancelRequested,
                format!("{intent}:{}", Uuid::new_v4().simple()),
                format!("Cancel requested: {why}"),
                json!({ "intent_id": intent, "reason": why }),
            );
            crate::trace::append(tx, tenant, ev).await?;
        }
    }
    Ok(rows.len() as u64)
}

/// `why` of the cancels queued when a person withdraws a strategy approval (V-2).
pub const STRATEGY_WITHDRAWN: &str = "strategy approval withdrawn";
/// `why` of the cancels the worker's sweep queues for a strategy version that no longer passes
/// [`check_strategy`] (a changed digest voided its approval, or it was quarantined: V-2).
pub const STRATEGY_NOT_CURRENT: &str = "strategy approval no longer current";

/// Queues the cancel (as [`withdraw_live_entries`]) of every unsent or working live entry of this
/// tenant whose strategy version no longer passes [`check_strategy`], on `account` only when
/// given and of `version` only when given. Entries without a decision are left to the send-time
/// check (which refuses them). Exits, protective orders and flatten are never touched. Returns how
/// many. V-2.
pub(crate) async fn withdraw_unapproved_entries(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: Option<AccountId>,
    version: Option<&str>,
    why: &str,
) -> Result<u64, StorageError> {
    let states: Vec<String> = WITHDRAWN_ENTRY_STATES
        .iter()
        .map(|s| s.to_string())
        .collect();
    let rows: Vec<(Uuid, Uuid, String)> = sqlx::query_as(
        "SELECT i.account_id, i.intent_id, d.proposal->>'strategy_version'
           FROM desk.order_intent i
           JOIN desk.decision d ON d.tenant_id = i.tenant_id AND d.decision_id = i.decision_id
          WHERE i.tenant_id = desk.current_tenant() AND i.environment = 'live'
            AND i.kind = 'entry' AND i.state = ANY($1)
            AND ($2::uuid IS NULL OR i.account_id = $2)
            AND d.proposal->>'strategy_version' IS NOT NULL
            AND ($3::text IS NULL OR d.proposal->>'strategy_version' = $3)
          ORDER BY i.account_id, i.intent_id",
    )
    .bind(&states)
    .bind(account.map(|a| a.as_uuid()))
    .bind(version)
    .fetch_all(&mut **tx)
    .await?;
    let mut verdicts: std::collections::BTreeMap<String, bool> = Default::default();
    let mut by_account: std::collections::BTreeMap<Uuid, Vec<Uuid>> = Default::default();
    for (acct, intent, v) in rows {
        let approved = match verdicts.get(&v) {
            Some(ok) => *ok,
            None => {
                let ok = match check_strategy(tx, &v).await {
                    Ok(()) => true,
                    Err(StorageError::Api(e)) if e.code == ErrorCode::LiveDisabled => false,
                    Err(other) => return Err(other),
                };
                verdicts.insert(v, ok);
                ok
            }
        };
        if !approved {
            by_account.entry(acct).or_default().push(intent);
        }
    }
    let mut n = 0;
    for (acct, intents) in by_account {
        n += cancel_live_entries(tx, tenant, AccountId::from_uuid(acct), Some(&intents), why)
            .await?;
    }
    Ok(n)
}

/// For the account worker (which cannot write live access): when the live authority of
/// `account` has expired at wall-clock `now` but nothing has re-locked yet, queues the cancel of
/// its live entries (as [`withdraw_live_entries`]). Otherwise queues the cancel of its live
/// entries whose strategy version no longer passes [`check_strategy`] (V-2: a changed digest voids
/// an approval without anyone withdrawing it). Returns how many. Read errors propagate.
pub async fn withdraw_expired_entries(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    now: DateTime<Utc>,
) -> Result<u64, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move {
            let expired: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM desk.live_access
                  WHERE tenant_id = desk.current_tenant() AND account_id = $1
                    AND (authority_expires_at IS NULL OR authority_expires_at <= $2
                         OR revoked_at IS NOT NULL OR unlocked_at IS NULL))",
            )
            .bind(account.as_uuid())
            .bind(now)
            .fetch_one(&mut **tx)
            .await?;
            if !expired {
                return withdraw_unapproved_entries(
                    tx,
                    tenant,
                    Some(account),
                    None,
                    STRATEGY_NOT_CURRENT,
                )
                .await;
            }
            withdraw_live_entries(tx, tenant, account, "live authority expired").await
        }
        .boxed()
    })
    .await
}

/// The live account's routed connection: Alpaca live when the chosen connection is one,
/// otherwise `None`.
pub async fn routes_to_alpaca_live(
    tx: &mut Tx<'_>,
    account: AccountId,
) -> Result<bool, StorageError> {
    Ok(load(tx, account)
        .await?
        .and_then(|r| r.connection)
        .is_some_and(|(_, c)| {
            c.broker == "alpaca" && c.environment == Environment::Live && !c.withdrawn
        }))
}

fn view(
    account: AccountId,
    row: &Row0,
    proof: PaperProof,
    facts: &LiveFacts,
    operator_enabled: bool,
    now: DateTime<Utc>,
) -> LiveAccessView {
    let connection = row.connection.as_ref().map(|(_, c)| c);
    let broker_label = connection.map(|c| match c.broker.as_str() {
        "alpaca" => "Alpaca",
        "robinhood_mcp" => "Robinhood MCP",
        _ => "Local simulator",
    });
    let broker_done = connection.is_some_and(|c| {
        c.alias.as_deref().is_some_and(|a| !a.trim().is_empty())
            && c.credential_ref.as_deref().is_some_and(|r| r.len() > 6)
            && !c.withdrawn
    });
    let summary = connection.filter(|_| broker_done).map(|c| {
        format!(
            "{} · {} · {}",
            broker_label.unwrap_or_default(),
            c.alias.clone().unwrap_or_default(),
            c.credential_ref.clone().unwrap_or_default()
        )
    });
    let money = |f: fn(&LiveLimits) -> Decimal| row.limits.as_ref().map(|l| fmt2(f(l)));
    let authority_done = row.authority.is_some()
        && row.authority_expires_at.is_some_and(|at| now < at)
        && row.revoked_at.is_none();
    let unlocked = row.unlocked_at.is_some()
        && row.revoked_at.is_none()
        && row.authority_expires_at.is_some_and(|at| now < at);
    let ready = live::live_ready(facts, now);
    LiveAccessView {
        account_id: account,
        operator_enabled,
        steps: vec![
            LiveStep::Broker {
                done: broker_done,
                broker: broker_label.map(str::to_owned),
                alias: connection.and_then(|c| c.alias.clone()),
                credential_ref: connection.and_then(|c| c.credential_ref.clone()),
                summary,
            },
            LiveStep::PaperProof {
                done: proof.done(),
                closed_trades: proof.closed_trades,
                net: fmt2(proof.net),
            },
            LiveStep::Limits {
                done: row.limits.is_some(),
                capital: money(|l| l.capital),
                planned_loss: money(|l| l.planned_loss),
                stress_limit: money(|l| l.stress_limit),
                daily_loss: money(|l| l.daily_loss),
            },
            LiveStep::Authority {
                done: authority_done,
                authority: row.authority.map(|a| a.as_str().to_owned()),
                expires_at: row.authority_expires_at,
                expiry_choice: row.expiry_choice.map(|c| c.as_str().to_owned()),
            },
            LiveStep::Unlock {
                done: unlocked,
                unlocked_at: row.unlocked_at.filter(|_| unlocked),
            },
        ],
        unlocked,
        live_ready: ready.is_ok(),
        blocked_reason: ready.err().map(|r| r.message().to_owned()),
        authority_expires_at: row.authority_expires_at,
        revoked_at: row.revoked_at,
        revocable: row.connection.is_some()
            || row.authority.is_some()
            || row.unlocked_at.is_some()
            || row.limits.is_some(),
        revision: row.revision.max(1),
        baseline: None,
    }
}

async fn view_in_tx(
    tx: &mut Tx<'_>,
    account: AccountId,
    operator_enabled: bool,
    now: DateTime<Utc>,
) -> Result<LiveAccessView, StorageError> {
    let row = load(tx, account).await?.unwrap_or(Row0 {
        revision: 1,
        ..Row0::default()
    });
    let proof = paper_proof(tx).await?;
    let f = facts(tx, account, operator_enabled).await?;
    let mut out = view(account, &row, proof, &f, operator_enabled, now);
    out.baseline = crate::live_baseline::latest(tx, account)
        .await?
        .map(|b| b.summary());
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Writes. One serializable transaction each, locking the live account row (as T1 does).
// ---------------------------------------------------------------------------------------------

/// The acting user must be a user of this tenant: a service token or worker has none.
async fn human(tx: &mut Tx<'_>, user: UserId) -> Result<(), StorageError> {
    let known: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.app_user
          WHERE tenant_id = desk.current_tenant() AND user_id = $1)",
    )
    .bind(user.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    if !known {
        return Err(forbidden("Only a signed-in person can change live access."));
    }
    Ok(())
}

/// Locks the live account and makes sure its live access row exists.
async fn lock(tx: &mut Tx<'_>, tenant: TenantId) -> Result<AccountId, StorageError> {
    let account = live_account(tx).await?;
    sqlx::query(
        "SELECT 1 FROM desk.account
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 FOR UPDATE",
    )
    .bind(account.as_uuid())
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO desk.live_access (tenant_id, account_id) VALUES ($1, $2)
         ON CONFLICT (tenant_id, account_id) DO NOTHING",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "SELECT 1 FROM desk.live_access
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 FOR UPDATE",
    )
    .bind(account.as_uuid())
    .execute(&mut **tx)
    .await?;
    Ok(account)
}

async fn event(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    step: &str,
    actor: Option<UserId>,
    detail: serde_json::Value,
) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT INTO desk.live_access_event (tenant_id, account_id, step, actor_user_id, revision,
           detail)
         SELECT $1, $2, $3, $4, revision, $5 FROM desk.live_access
          WHERE tenant_id = $1 AND account_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .bind(step)
    .bind(actor.map(|u| u.as_uuid()))
    .bind(detail)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Turns new live entries off on the account row.
async fn lock_account(
    tx: &mut Tx<'_>,
    account: AccountId,
    reason: &str,
) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE desk.account SET entry_enabled = false, live_disabled_reason = $2,
                live_unlocked_at = NULL
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND environment = 'live'",
    )
    .bind(account.as_uuid())
    .bind(reason)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Expiry downgrades to locked: an unlocked authority whose wall-clock expiry has passed.
async fn expire_if_due(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    now: DateTime<Utc>,
) -> Result<bool, StorageError> {
    let expired: Option<DateTime<Utc>> = sqlx::query_scalar(
        "UPDATE desk.live_access SET unlocked_at = NULL, unlocked_by = NULL,
                revision = revision + 1, updated_at = now()
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
            AND unlocked_at IS NOT NULL AND authority_expires_at <= $2
          RETURNING authority_expires_at",
    )
    .bind(account.as_uuid())
    .bind(now)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(at) = expired else {
        return Ok(false);
    };
    lock_account(tx, account, "Live authority expired.").await?;
    withdraw_live_entries(tx, tenant, account, "live authority expired").await?;
    event(
        tx,
        tenant,
        account,
        "expire",
        None,
        json!({ "expired_at": at }),
    )
    .await?;
    Ok(true)
}

/// Any change of terms after an unlock re-locks: changed terms need a new GO LIVE.
async fn relock(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    user: UserId,
    step: &str,
) -> Result<(), StorageError> {
    let was: bool = sqlx::query_scalar(
        "UPDATE desk.live_access SET unlocked_at = NULL, unlocked_by = NULL
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
            AND unlocked_at IS NOT NULL
          RETURNING true",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .unwrap_or(false);
    if was {
        lock_account(tx, account, LOCKED_REASON).await?;
        withdraw_live_entries(tx, tenant, account, "live access re-locked").await?;
        event(
            tx,
            tenant,
            account,
            "relock",
            Some(user),
            json!({ "changed": step }),
        )
        .await?;
    }
    Ok(())
}

/// A change of a term kept outside live access that a live account depends on (the live
/// connection's market universe, R-G 3): re-locks the account that has `connection` as its
/// live-access connection, and does nothing for any other connection. It only ever locks: it
/// never unlocks and never widens anything.
pub async fn relock_for_connection(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    user: UserId,
    connection: ConnectionId,
    step: &str,
) -> Result<(), StorageError> {
    let account: Option<Uuid> = sqlx::query_scalar(
        "SELECT account_id FROM desk.live_access
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1",
    )
    .bind(connection.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    match account {
        Some(account) => relock(tx, tenant, AccountId::from_uuid(account), user, step).await,
        None => Ok(()),
    }
}

async fn bump(tx: &mut Tx<'_>, account: AccountId) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE desk.live_access SET revision = revision + 1, updated_at = now()
          WHERE tenant_id = desk.current_tenant() AND account_id = $1",
    )
    .bind(account.as_uuid())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// `Idempotency-Key` of a live-access change: the same key with the same request replays the
/// stored response; with another request it is refused. Looked up and stored inside the change's
/// own transaction (R4-8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Idem {
    pub key: String,
    /// Canonical digest of the request body (`idempotency::request_hash`).
    pub hash: String,
}

impl Idem {
    pub fn new<T: Serialize>(key: impl Into<String>, body: &T) -> Self {
        Self {
            key: key.into(),
            hash: crate::idempotency::request_hash(body),
        }
    }
}

const UNLOCK_SCOPE: &str = "POST /v1/live-access/unlock";
const REVOKE_SCOPE: &str = "POST /v1/live-access/revoke";

async fn write_idem<F>(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    operator_enabled: bool,
    now: DateTime<Utc>,
    idem: Option<(&'static str, Idem)>,
    f: F,
) -> Result<LiveAccessView, StorageError>
where
    F: for<'c> Fn(
            &'c mut Tx<'static>,
            AccountId,
        ) -> futures::future::BoxFuture<'c, Result<(), StorageError>>
        + Send
        + Sync
        + 'static,
{
    if let Some((_, i)) = &idem {
        if i.key.len() < 8 || i.key.len() > 200 {
            return Err(invalid("Idempotency-Key must be 8 to 200 characters."));
        }
    }
    let f = std::sync::Arc::new(f);
    let idem = std::sync::Arc::new(idem);
    tx::with_retry(pool, tenant, move |tx| {
        let (f, idem) = (f.clone(), idem.clone());
        async move {
            human(tx, user).await?;
            // R-B 3: a stored revoke is only a replay while the account is in fact locked.
            let mut stored_revoke: Option<serde_json::Value> = None;
            if let Some((scope, i)) = idem.as_ref() {
                match crate::idempotency::lookup(tx, scope, &i.key, &i.hash).await? {
                    crate::idempotency::Lookup::Miss => {}
                    crate::idempotency::Lookup::Hit { body, .. } => {
                        if *scope == REVOKE_SCOPE {
                            stored_revoke = Some(body);
                        } else {
                            return serde_json::from_value(body).map_err(|e| {
                                domain::error::DomainError::Invalid(format!("stored response: {e}"))
                                    .into()
                            });
                        }
                    }
                    crate::idempotency::Lookup::Conflict => {
                        return Err(StorageError::Api(ApiError::new(
                            ErrorCode::IdempotencyConflict,
                            "This Idempotency-Key was used with a different request.",
                        )));
                    }
                }
            }
            let account = lock(tx, tenant).await?;
            expire_if_due(tx, tenant, account, now).await?;
            let mut rerun = false;
            if let Some(body) = stored_revoke {
                let row = load(tx, account).await?.unwrap_or_default();
                if row.unlocked_at.is_some() && row.revoked_at.is_none() {
                    // Unlocked again since: revoke runs (it is idempotent); its key is spent.
                    rerun = true;
                } else {
                    return serde_json::from_value(body).map_err(|e| {
                        domain::error::DomainError::Invalid(format!("stored response: {e}")).into()
                    });
                }
            }
            f(tx, account).await?;
            let view = view_in_tx(tx, account, operator_enabled, now).await?;
            if let (false, Some((scope, i))) = (rerun, idem.as_ref()) {
                let body = serde_json::to_value(&view)
                    .map_err(|e| domain::error::DomainError::Invalid(e.to_string()))?;
                crate::idempotency::store(tx, tenant, scope, &i.key, &i.hash, 200, &body).await?;
            }
            Ok(view)
        }
        .boxed()
    })
    .await
}

/// R-G 6: the replay of a GO LIVE under its `Idempotency-Key`, looked up before any venue read.
/// `Some(view)` is the account as it is now (never a stale stored view); `None` is a new key.
/// The same key with another request is `IDEMPOTENCY_CONFLICT`. Nothing is written.
pub async fn replay_unlock(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    operator_enabled: bool,
    now: DateTime<Utc>,
    idem: Idem,
) -> Result<Option<LiveAccessView>, StorageError> {
    if idem.key.len() < 8 || idem.key.len() > 200 {
        return Err(invalid("Idempotency-Key must be 8 to 200 characters."));
    }
    let idem = std::sync::Arc::new(idem);
    tx::with_retry(pool, tenant, move |tx| {
        let idem = idem.clone();
        async move {
            human(tx, user).await?;
            match crate::idempotency::lookup(tx, UNLOCK_SCOPE, &idem.key, &idem.hash).await? {
                crate::idempotency::Lookup::Miss => Ok(None),
                crate::idempotency::Lookup::Hit { .. } => {
                    let account = live_account(tx).await?;
                    Ok(Some(view_in_tx(tx, account, operator_enabled, now).await?))
                }
                crate::idempotency::Lookup::Conflict => Err(StorageError::Api(ApiError::new(
                    ErrorCode::IdempotencyConflict,
                    "This Idempotency-Key was used with a different request.",
                ))),
            }
        }
        .boxed()
    })
    .await
}

/// `GET /v1/live-access`. Downgrades an expired unlock to locked on the way.
pub async fn get_live_access(
    pool: &PgPool,
    tenant: TenantId,
    operator_enabled: bool,
    now: DateTime<Utc>,
) -> Result<LiveAccessView, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move {
            let account = live_account(tx).await?;
            expire_if_due(tx, tenant, account, now).await?;
            view_in_tx(tx, account, operator_enabled, now).await
        }
        .boxed()
    })
    .await
}

fn credential_ok(r: &str) -> bool {
    r.strip_prefix("vault:")
        .is_some_and(|rest| !rest.trim().is_empty() && rest.len() <= 200)
}

/// [`save_broker_idem`] without an `Idempotency-Key`.
pub async fn save_broker(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    input: BrokerInput,
    operator_enabled: bool,
    now: DateTime<Utc>,
) -> Result<LiveAccessView, StorageError> {
    save_broker_idem(pool, tenant, user, input, operator_enabled, now, None).await
}

/// Step 1, `PUT /v1/live-access/broker`: creates or updates the live account's connection and
/// chooses it. A live credential reference may not be one a paper connection uses. Robinhood is
/// saved, but never makes the account ready.
pub async fn save_broker_idem(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    input: BrokerInput,
    operator_enabled: bool,
    now: DateTime<Utc>,
    idem: Option<Idem>,
) -> Result<LiveAccessView, StorageError> {
    let alias = input.alias.trim().to_owned();
    if alias.is_empty() || alias.chars().count() > 72 {
        return Err(invalid("Enter an account alias."));
    }
    if !credential_ok(&input.credential_ref) {
        return Err(invalid(
            "Enter a vault credential reference that starts with vault:.",
        ));
    }
    let input = BrokerInput { alias, ..input };
    write_idem(
        pool,
        tenant,
        user,
        operator_enabled,
        now,
        idem.map(|i| ("PUT /v1/live-access/broker", i)),
        move |tx, account| {
            let input = input.clone();
            async move {
                let shared: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM desk.broker_connection
                  WHERE tenant_id = desk.current_tenant() AND environment = 'paper'
                    AND credential_ref = $1)",
                )
                .bind(&input.credential_ref)
                .fetch_one(&mut **tx)
                .await?;
                if shared {
                    return Err(invalid(
                        "Use a live credential reference: this one belongs to a paper connection.",
                    ));
                }
                let (broker, name, endpoint) = match input.broker {
                    LiveBroker::Alpaca => ("alpaca", "Alpaca", Some(ALPACA_LIVE_ENDPOINT)),
                    LiveBroker::RobinhoodMcp => ("robinhood_mcp", "Robinhood MCP", None),
                };
                // R1-1: while the live account holds anything at (or on its way to) its venue,
                // step 1 may not move it to another broker or credential: the worker that serves
                // the account and protects its shares follows that choice. Only the alias may
                // change.
                let current = load(tx, account).await?.and_then(|r| r.connection);
                // What step 1 stores, before this save: logged only when it changes.
                let chosen = "SELECT c.broker, c.alias, c.credential_ref
                                FROM desk.live_access la
                                JOIN desk.broker_connection c
                                  ON c.tenant_id = la.tenant_id AND c.connection_id = la.connection_id
                               WHERE la.tenant_id = desk.current_tenant() AND la.account_id = $1";
                let before: Option<(String, Option<String>, Option<String>)> =
                    sqlx::query_as(chosen)
                        .bind(account.as_uuid())
                        .fetch_optional(&mut **tx)
                        .await?;
                let same_venue = current.as_ref().is_some_and(|(_, c)| {
                    c.broker == broker
                        && c.credential_ref.as_deref() == Some(input.credential_ref.as_str())
                });
                if !same_venue && live_exposure(tx, account).await? {
                    return Err(conflict(LIVE_EXPOSURE_MESSAGE));
                }
                let existing: Option<Uuid> = sqlx::query_scalar(
                    "SELECT connection_id FROM desk.broker_connection
                  WHERE tenant_id = desk.current_tenant() AND account_id = $1
                    AND environment = 'live' AND broker = $2
                  ORDER BY connection_id LIMIT 1",
                )
                .bind(account.as_uuid())
                .bind(broker)
                .fetch_optional(&mut **tx)
                .await?;
                let id = match existing {
                    Some(id) => {
                        sqlx::query(
                            "UPDATE desk.broker_connection
                            SET alias = $2, credential_ref = $3,
                                endpoint = coalesce($4, endpoint),
                                support_status = CASE WHEN support_status = 'withdrawn'
                                                      THEN 'draft' ELSE support_status END,
                                updated_at = now()
                          WHERE tenant_id = desk.current_tenant() AND connection_id = $1",
                        )
                        .bind(id)
                        .bind(&input.alias)
                        .bind(&input.credential_ref)
                        .bind(endpoint)
                        .execute(&mut **tx)
                        .await?;
                        id
                    }
                    None => {
                        let id = Uuid::new_v4();
                        sqlx::query(
                        "INSERT INTO desk.broker_connection (tenant_id, connection_id, account_id,
                           environment, broker, display_name, external_account_ref, alias,
                           credential_ref, endpoint, support_status)
                         VALUES ($1,$2,$3,'live',$4,$5,$6,$7,$8,$9,'draft')",
                    )
                    .bind(tenant.as_uuid())
                    .bind(id)
                    .bind(account.as_uuid())
                    .bind(broker)
                    .bind(name)
                    // Replaced by the venue's own account id at unlock.
                    .bind(format!("pending:{tenant}:{id}"))
                    .bind(&input.alias)
                    .bind(&input.credential_ref)
                    .bind(endpoint)
                    .execute(&mut **tx)
                    .await?;
                        id
                    }
                };
                sqlx::query(
                    "UPDATE desk.live_access SET connection_id = $2, broker_saved_at = now()
                  WHERE tenant_id = desk.current_tenant() AND account_id = $1",
                )
                .bind(account.as_uuid())
                .bind(id)
                .execute(&mut **tx)
                .await?;
                let after: Option<(String, Option<String>, Option<String>)> =
                    sqlx::query_as(chosen)
                        .bind(account.as_uuid())
                        .fetch_optional(&mut **tx)
                        .await?;
                if before != after {
                    let name = crate::workspace::actor_name(tx, Some(user)).await?;
                    crate::workspace::log_by(
                        tx,
                        tenant,
                        "Live",
                        "Live · Broker connection saved",
                        Some(Environment::Live),
                        &name,
                    )
                    .await?;
                }
                relock(tx, tenant, account, user, "broker").await?;
                bump(tx, account).await?;
                event(
                    tx,
                    tenant,
                    account,
                    "broker",
                    Some(user),
                    json!({ "broker": broker, "alias": input.alias,
                        "ref": input.credential_ref, "connection_id": id }),
                )
                .await
            }
            .boxed()
        },
    )
    .await
}

/// [`save_limits_idem`] without an `Idempotency-Key`.
pub async fn save_limits(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    limits: LiveLimits,
    operator_enabled: bool,
    now: DateTime<Utc>,
) -> Result<LiveAccessView, StorageError> {
    save_limits_idem(pool, tenant, user, limits, operator_enabled, now, None).await
}

/// Step 3, `PUT /v1/live-access/limits`.
pub async fn save_limits_idem(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    limits: LiveLimits,
    operator_enabled: bool,
    now: DateTime<Utc>,
    idem: Option<Idem>,
) -> Result<LiveAccessView, StorageError> {
    limits.validate().map_err(invalid)?;
    write_idem(
        pool,
        tenant,
        user,
        operator_enabled,
        now,
        idem.map(|i| ("PUT /v1/live-access/limits", i)),
        move |tx, account| {
            async move {
                let stored =
                    "SELECT capital_usd, planned_loss_usd, stress_limit_usd, daily_loss_usd
                                FROM desk.live_access
                               WHERE tenant_id = desk.current_tenant() AND account_id = $1";
                type Stored = (
                    Option<Decimal>,
                    Option<Decimal>,
                    Option<Decimal>,
                    Option<Decimal>,
                );
                let before: Option<Stored> = sqlx::query_as(stored)
                    .bind(account.as_uuid())
                    .fetch_optional(&mut **tx)
                    .await?;
                sqlx::query(
                    "UPDATE desk.live_access SET capital_usd = $2, planned_loss_usd = $3,
                        stress_limit_usd = $4, daily_loss_usd = $5, limits_saved_at = now()
                  WHERE tenant_id = desk.current_tenant() AND account_id = $1",
                )
                .bind(account.as_uuid())
                .bind(limits.capital)
                .bind(limits.planned_loss)
                .bind(limits.stress_limit)
                .bind(limits.daily_loss)
                .execute(&mut **tx)
                .await?;
                let after: Option<Stored> = sqlx::query_as(stored)
                    .bind(account.as_uuid())
                    .fetch_optional(&mut **tx)
                    .await?;
                if before != after {
                    let name = crate::workspace::actor_name(tx, Some(user)).await?;
                    crate::workspace::log_by(
                        tx,
                        tenant,
                        "Live",
                        "Live · Live limits saved",
                        Some(Environment::Live),
                        &name,
                    )
                    .await?;
                }
                relock(tx, tenant, account, user, "limits").await?;
                bump(tx, account).await?;
                event(
                tx,
                tenant,
                account,
                "limits",
                Some(user),
                json!({ "capital": fmt2(limits.capital), "planned_loss": fmt2(limits.planned_loss),
                        "stress_limit": fmt2(limits.stress_limit),
                        "daily_loss": fmt2(limits.daily_loss) }),
            )
            .await
            }
            .boxed()
        },
    )
    .await
}

/// [`save_authority_idem`] without an `Idempotency-Key`.
pub async fn save_authority(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    authority: LiveAuthority,
    expiry: ExpiryChoice,
    operator_enabled: bool,
    now: DateTime<Utc>,
) -> Result<LiveAccessView, StorageError> {
    save_authority_idem(
        pool,
        tenant,
        user,
        authority,
        expiry,
        operator_enabled,
        now,
        None,
    )
    .await
}

/// The inputs of step 4 (`save_authority_with`).
pub struct SaveAuthority {
    pub authority: LiveAuthority,
    pub expiry: ExpiryChoice,
    pub operator_enabled: bool,
    pub now: DateTime<Utc>,
    pub idem: Option<Idem>,
}

/// Step 4 with its inputs in one struct: [`save_authority_idem`] delegates here.
pub async fn save_authority_with(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    input: SaveAuthority,
) -> Result<LiveAccessView, StorageError> {
    let SaveAuthority {
        authority,
        expiry,
        operator_enabled,
        now,
        idem,
    } = input;
    write_idem(
        pool,
        tenant,
        user,
        operator_enabled,
        now,
        idem.map(|i| ("PUT /v1/live-access/authority", i)),
        move |tx, account| {
            async move {
                // R1-12: "session" ends at the venue calendar's close when it is earlier (a half
                // day); never later than 16:00 New York of the trading day.
                let expires_at =
                    expiry.expires_at_with_calendar(now, calendar_close(tx, now).await?);
                let stored = "SELECT authority, expiry_choice FROM desk.live_access
                               WHERE tenant_id = desk.current_tenant() AND account_id = $1";
                let before: Option<(Option<String>, Option<String>)> = sqlx::query_as(stored)
                    .bind(account.as_uuid())
                    .fetch_optional(&mut **tx)
                    .await?;
                sqlx::query(
                    "UPDATE desk.live_access SET authority = $2, expiry_choice = $3,
                        authority_expires_at = $4
                  WHERE tenant_id = desk.current_tenant() AND account_id = $1",
                )
                .bind(account.as_uuid())
                .bind(authority.as_str())
                .bind(expiry.as_str())
                .bind(expires_at)
                .execute(&mut **tx)
                .await?;
                let after: Option<(Option<String>, Option<String>)> = sqlx::query_as(stored)
                    .bind(account.as_uuid())
                    .fetch_optional(&mut **tx)
                    .await?;
                if before != after {
                    let name = crate::workspace::actor_name(tx, Some(user)).await?;
                    crate::workspace::log_by(
                        tx,
                        tenant,
                        "Live",
                        "Live · Authority saved",
                        Some(Environment::Live),
                        &name,
                    )
                    .await?;
                }
                relock(tx, tenant, account, user, "authority").await?;
                bump(tx, account).await?;
                event(
                    tx,
                    tenant,
                    account,
                    "authority",
                    Some(user),
                    json!({ "authority": authority.as_str(), "expiry": expiry.as_str(),
                        "expires_at": expires_at }),
                )
                .await
            }
            .boxed()
        },
    )
    .await
}

/// Step 4, `PUT /v1/live-access/authority`. The expiry is computed here from the wall-clock `now`
/// and stored as an absolute time. Kept for callers; same as [`save_authority_with`].
#[allow(clippy::too_many_arguments)]
pub async fn save_authority_idem(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    authority: LiveAuthority,
    expiry: ExpiryChoice,
    operator_enabled: bool,
    now: DateTime<Utc>,
    idem: Option<Idem>,
) -> Result<LiveAccessView, StorageError> {
    save_authority_with(
        pool,
        tenant,
        user,
        SaveAuthority {
            authority,
            expiry,
            operator_enabled,
            now,
            idem,
        },
    )
    .await
}

/// The earliest close after `now` in the tenant's ingested venue calendar, if any.
async fn calendar_close(
    tx: &mut Tx<'_>,
    now: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT min(close_at) FROM desk.market_session
          WHERE tenant_id = desk.current_tenant() AND close_at > $1",
    )
    .bind(now)
    .fetch_one(&mut **tx)
    .await?)
}

/// [`unlock_checked`] without the connection the reading was taken for and without an
/// `Idempotency-Key`.
pub async fn unlock(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    phrase: &str,
    reading: BrokerReading,
    operator_enabled: bool,
    now: DateTime<Utc>,
) -> Result<LiveAccessView, StorageError> {
    unlock_checked(
        pool,
        tenant,
        user,
        phrase,
        None,
        reading,
        operator_enabled,
        now,
        None,
    )
    .await
}

/// Step 5, `POST /v1/live-access/unlock`. Needs the exact phrase GO LIVE, the operator flag, and
/// steps 1-4 re-derived inside this transaction (including a fresh paper proof). `reading` is the
/// live venue's account, read by the caller just before: on the first unlock of an account that
/// never traded it sets the opening cash. Unlocking an unlocked account changes nothing.
///
/// Re-checked inside the transaction (R1-6): `read_connection`, when given, must still be the
/// chosen connection; the reading must name a real venue account (never a placeholder); and
/// while the account holds positions or orders, it must be the venue account already bound.
/// Any live entry left over from an earlier authority is withdrawn first (R1-4b).
#[allow(clippy::too_many_arguments)]
pub async fn unlock_checked(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    phrase: &str,
    read_connection: Option<ConnectionId>,
    reading: BrokerReading,
    operator_enabled: bool,
    now: DateTime<Utc>,
    idem: Option<Idem>,
) -> Result<LiveAccessView, StorageError> {
    if phrase != UNLOCK_PHRASE {
        return Err(invalid("Type GO LIVE to unlock live trading."));
    }
    if !operator_enabled {
        return Err(refused(LiveRefusal::OperatorDisabled));
    }
    if reading.cash < Decimal::ZERO || reading.broker_account_ref.trim().is_empty() {
        return Err(invalid("The live broker account could not be read."));
    }
    let scope_hash = Idem::new(String::new(), &json!({ "confirm": phrase }));
    let idem = idem.map(|i| Idem {
        hash: scope_hash.hash.clone(),
        ..i
    });
    write_idem(
        pool,
        tenant,
        user,
        operator_enabled,
        now,
        idem.map(|i| (UNLOCK_SCOPE, i)),
        move |tx, account| {
        let reading = reading.clone();
        async move {
            let row = load(tx, account).await?.unwrap_or_default();
            if row.unlocked_at.is_some() && row.revoked_at.is_none() {
                return Ok(());
            }
            // Steps 1-4 as the gate sees them, with this unlock assumed.
            let mut f = facts(tx, account, operator_enabled).await?;
            f.unlocked_at = Some(now);
            f.revoked_at = None;
            f.account_entry_enabled = true;
            match live::live_ready(&f, now) {
                Ok(()) => {}
                Err(r @ (LiveRefusal::OperatorDisabled | LiveRefusal::RobinhoodLive)) => {
                    return Err(refused(r))
                }
                Err(LiveRefusal::AuthorityExpired) => {
                    return Err(conflict(
                        "The live authority has expired. Choose it again before unlocking.",
                    ))
                }
                Err(r) => return Err(conflict(r.message())),
            }
            let venue_ref = reading.broker_account_ref.trim();
            if venue_ref == "unread" || venue_ref.starts_with("pending:") {
                return Err(conflict("The live broker account could not be read."));
            }
            if let Some(read) = read_connection {
                if row.connection.as_ref().map(|(id, _)| *id) != Some(read.as_uuid()) {
                    return Err(conflict(
                        "The live broker connection changed while it was read. Try again.",
                    ));
                }
            }
            if let Some((id, _)) = &row.connection {
                let bound: Option<String> = sqlx::query_scalar(
                    "SELECT external_account_ref FROM desk.broker_connection
                      WHERE tenant_id = desk.current_tenant() AND connection_id = $1",
                )
                .bind(id)
                .fetch_optional(&mut **tx)
                .await?;
                let rebinding = bound
                    .as_deref()
                    .is_some_and(|b| !b.starts_with("pending:") && b != venue_ref);
                if rebinding && live_exposure(tx, account).await? {
                    return Err(conflict(
                        "The live key reaches another Alpaca account than the one holding this account's positions.",
                    ));
                }
            }
            withdraw_live_entries(tx, tenant, account, "left over from an earlier live authority")
                .await?;
            let Some((connection, _)) = row.connection else {
                return Err(conflict(LiveRefusal::NoConnection.message()));
            };
            sqlx::query(
                "UPDATE desk.broker_connection SET external_account_ref = $2, updated_at = now()
                  WHERE tenant_id = desk.current_tenant() AND connection_id = $1",
            )
            .bind(connection)
            .bind(reading.broker_account_ref.trim())
            .execute(&mut **tx)
            .await
            .map_err(|e| match e.as_database_error().and_then(|d| d.code()) {
                Some(c) if c == "23505" => conflict(
                    "This Alpaca live account is already connected to another account.",
                ),
                _ => e.into(),
            })?;
            // M3: what the venue account held at this GO LIVE, in this same transaction (a replay
            // returned above and writes none).
            crate::live_baseline::capture(tx, account, now, &reading).await?;
            sqlx::query(
                "UPDATE desk.live_access SET unlocked_at = $2, unlocked_by = $3,
                        revoked_at = NULL, revoked_by = NULL, revoke_reason = NULL,
                        opening_cash_usd = $4
                  WHERE tenant_id = desk.current_tenant() AND account_id = $1",
            )
            .bind(account.as_uuid())
            .bind(now)
            .bind(user.as_uuid())
            .bind(reading.cash)
            .execute(&mut **tx)
            .await?;
            // Opening cash only from the venue, and only for an account that never held anything.
            sqlx::query(
                "UPDATE desk.account a SET available_usd = $2, opening_cash_usd = $2
                  WHERE a.tenant_id = desk.current_tenant() AND a.account_id = $1
                    AND a.reserved_usd = 0 AND a.opening_cash_usd = 0
                    AND NOT EXISTS (SELECT 1 FROM desk.execution e
                                     WHERE e.tenant_id = a.tenant_id AND e.account_id = a.account_id)
                    AND NOT EXISTS (SELECT 1 FROM desk.journal_transaction j
                                     WHERE j.tenant_id = a.tenant_id AND j.account_id = a.account_id
                                       AND j.kind IN ('entry_fill', 'exit_fill', 'fee',
                                                      'external_activity'))",
            )
            .bind(account.as_uuid())
            .bind(reading.cash)
            .execute(&mut **tx)
            .await?;
            sqlx::query(
                "UPDATE desk.account SET entry_enabled = true, live_disabled_reason = NULL,
                        live_unlocked_at = $2
                  WHERE tenant_id = desk.current_tenant() AND account_id = $1
                    AND environment = 'live'",
            )
            .bind(account.as_uuid())
            .bind(now)
            .execute(&mut **tx)
            .await?;
            bump(tx, account).await?;
            event(
                tx,
                tenant,
                account,
                "unlock",
                Some(user),
                json!({ "broker_account_ref": reading.broker_account_ref.trim(),
                        "broker_cash": fmt2(reading.cash) }),
            )
            .await?;
            crate::activity::log(
                tx,
                tenant,
                "Live",
                "Live trading unlocked (GO LIVE)",
                now,
                Some(Environment::Live),
            )
            .await
        }
        .boxed()
    })
    .await
}

/// [`revoke_idem`] without an `Idempotency-Key`.
pub async fn revoke(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    reason: &str,
    operator_enabled: bool,
    now: DateTime<Utc>,
) -> Result<LiveAccessView, StorageError> {
    revoke_idem(pool, tenant, user, reason, operator_enabled, now, None).await
}

/// `POST /v1/live-access/revoke`: locks at once. Positions are not sold and resting protective
/// orders stay; exits still route while the operator flag is on.
pub async fn revoke_idem(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    reason: &str,
    operator_enabled: bool,
    now: DateTime<Utc>,
    idem: Option<Idem>,
) -> Result<LiveAccessView, StorageError> {
    let reason = reason.trim().to_owned();
    if reason.is_empty() || reason.chars().count() > 500 {
        return Err(invalid("Give a reason of at most 500 characters."));
    }
    write_idem(
        pool,
        tenant,
        user,
        operator_enabled,
        now,
        idem.map(|i| (REVOKE_SCOPE, i)),
        move |tx, account| {
            let reason = reason.clone();
            async move {
                sqlx::query(
                "UPDATE desk.live_access SET revoked_at = $2, revoked_by = $3, revoke_reason = $4,
                        unlocked_at = NULL, unlocked_by = NULL
                  WHERE tenant_id = desk.current_tenant() AND account_id = $1",
            )
            .bind(account.as_uuid())
            .bind(now)
            .bind(user.as_uuid())
            .bind(&reason)
            .execute(&mut **tx)
            .await?;
                lock_account(tx, account, "Live trading was revoked.").await?;
                withdraw_live_entries(tx, tenant, account, "live trading revoked").await?;
                bump(tx, account).await?;
                event(
                    tx,
                    tenant,
                    account,
                    "revoke",
                    Some(user),
                    json!({ "reason": reason }),
                )
                .await?;
                crate::activity::log(
                    tx,
                    tenant,
                    "Live",
                    &format!("Live trading revoked: {reason}"),
                    now,
                    Some(Environment::Live),
                )
                .await
            }
            .boxed()
        },
    )
    .await
}

/// The connection the live account routes to, for the broker read before an unlock.
pub async fn chosen_connection(
    pool: &PgPool,
    tenant: TenantId,
) -> Result<Option<(ConnectionId, String, Option<String>)>, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let account = live_account(&mut tx).await?;
    let row = load(&mut tx, account).await?;
    tx.commit().await?;
    Ok(row
        .and_then(|r| r.connection)
        .map(|(id, c)| (ConnectionId::from_uuid(id), c.broker, c.credential_ref)))
}
