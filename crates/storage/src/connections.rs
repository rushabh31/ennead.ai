//! Owner: task D. Broker connection tiles and integration drafts. Drafts never enable anything.
use crate::idempotency::{self, Lookup};
use crate::positions::LIVE_STATES;
use crate::tx::{self, Tx};
use crate::StorageError;
use chrono::Utc;
use domain::enums::{Environment, GatewayKind};
use domain::error::{ApiError, ErrorCode};
use domain::ids::{AccountId, ConnectionId, RunId, TenantId, UserId};
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

/// OpenAPI `ConnectionDraft`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionDraft {
    /// "Paper" | "Live"
    pub environment: String,
    pub alias: String,
    #[serde(rename = "ref")]
    pub credential_ref: String,
    pub endpoint: String,
}

/// OpenAPI `Connection`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionDto {
    pub connection_id: ConnectionId,
    pub name: String,
    pub broker: String,
    pub subtitle: String,
    pub status_label: String,
    pub execution_label: String,
    pub environment: Environment,
    pub support_status: String,
    pub draft: Option<ConnectionDraft>,
}

impl ConnectionDto {
    pub fn gateway(&self) -> GatewayKind {
        gateway_of(&self.broker)
    }
}

const SELECT: &str =
    "SELECT c.connection_id, c.broker, c.environment::text AS env, c.support_status, c.config
   FROM desk.broker_connection c
   JOIN desk.account a USING (tenant_id, account_id, environment)
  WHERE c.tenant_id = desk.current_tenant() AND a.account_kind = 'standard'";

fn from_row(r: sqlx::postgres::PgRow) -> Result<ConnectionDto, StorageError> {
    let broker: String = r.try_get("broker")?;
    let support_status: String = r.try_get("support_status")?;
    let config: Value = r.try_get("config")?;
    let draft: Option<ConnectionDraft> = serde_json::from_value(config["draft"].clone()).ok();
    let (name, subtitle) = match broker.as_str() {
        "alpaca" => ("Alpaca", "Paper and live API setup"),
        "robinhood_mcp" => ("Robinhood MCP", "Dedicated external-agent account"),
        _ => ("Local simulator", "Seeded offline execution"),
    };
    let simulator = broker == "simulator";
    let status_label = match (&draft, simulator) {
        (_, true) => "Paper engine",
        (Some(_), false) => "Draft configured",
        (None, false) if support_status == "paper_tested" => "Paper tested",
        (None, false) => "Setup available",
    };
    let execution_label = if simulator {
        "Simulated"
    } else if support_status == "paper_tested" {
        "Paper API"
    } else {
        "Design preview"
    };
    Ok(ConnectionDto {
        connection_id: ConnectionId::from_uuid(r.try_get("connection_id")?),
        name: name.into(),
        subtitle: subtitle.into(),
        status_label: status_label.into(),
        execution_label: execution_label.into(),
        environment: r.try_get::<String, _>("env")?.parse()?,
        broker,
        support_status,
        draft,
    })
}

/// Whether the connection's account already routes to `target` (a switch there changes nothing).
pub async fn routes_to(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    target: GatewayKind,
) -> Result<bool, StorageError> {
    let (account, env): (Uuid, String) = sqlx::query_as(
        "SELECT a.account_id, a.environment::text FROM desk.account a
           JOIN desk.broker_connection c USING (tenant_id, account_id, environment)
          WHERE c.tenant_id = desk.current_tenant() AND c.connection_id = $1",
    )
    .bind(connection.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    Ok(gateway_for_account(tx, AccountId::from_uuid(account), env.parse()?).await? == target)
}

/// The venue an account's orders go to (SC-3). Withdrawn connections are ignored. A simulator
/// connection wins over any other, so the seeded Alpaca placeholder never redirects an account to
/// a venue: withdraw the simulator connection to switch. No connection means the simulator.
/// A live account routes to Alpaca live when live access chose an Alpaca live connection, and is
/// refused (`LIVE_DISABLED`) otherwise.
pub async fn gateway_for_account(
    tx: &mut Tx<'_>,
    account: AccountId,
    env: Environment,
) -> Result<GatewayKind, StorageError> {
    if env == Environment::Live {
        // Live routing comes only from live access (step 1): Alpaca live, never Robinhood. Whether
        // an order may actually go out is the live gate's decision (T1 and the worker).
        if crate::live_access::routes_to_alpaca_live(tx, account).await? {
            return Ok(GatewayKind::AlpacaLive);
        }
        return Err(StorageError::Api(ApiError::new(
            ErrorCode::LiveDisabled,
            crate::seed::LIVE_DISABLED_REASON,
        )));
    }
    let broker: Option<String> = sqlx::query_scalar(
        "SELECT broker FROM desk.broker_connection
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
            AND environment = $2::desk.environment AND support_status <> 'withdrawn'
          ORDER BY array_position(ARRAY['simulator','alpaca','robinhood_mcp'], broker)
          LIMIT 1",
    )
    .bind(account.as_uuid())
    .bind(env.as_str())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(broker.map_or(GatewayKind::Simulator, |b| gateway_of(&b)))
}

fn gateway_of(broker: &str) -> GatewayKind {
    match broker {
        "alpaca" => GatewayKind::AlpacaPaper,
        "robinhood_mcp" => GatewayKind::RobinhoodMcp,
        _ => GatewayKind::Simulator,
    }
}

/// Desk symbol -> venue symbol of the account's Alpaca connection (SC-11), from
/// `config.symbol_map`; empty when it has none. A map that is not an object of non-blank strings
/// is refused rather than ignored.
pub async fn alpaca_symbol_map(
    tx: &mut Tx<'_>,
    account: AccountId,
    env: Environment,
) -> Result<BTreeMap<String, String>, StorageError> {
    let map: Option<Value> = sqlx::query_scalar::<_, Option<Value>>(
        "SELECT config->'symbol_map' FROM desk.broker_connection
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
            AND environment = $2::desk.environment AND broker = 'alpaca'
            AND support_status <> 'withdrawn'
          ORDER BY connection_id LIMIT 1",
    )
    .bind(account.as_uuid())
    .bind(env.as_str())
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    let Some(map) = map else {
        return Ok(BTreeMap::new());
    };
    serde_json::from_value::<BTreeMap<String, String>>(map)
        .ok()
        .filter(|m| {
            m.iter()
                .all(|(desk, venue)| !desk.trim().is_empty() && !venue.trim().is_empty())
        })
        .ok_or_else(|| invalid("The Alpaca symbol map must map desk symbols to venue symbols."))
}

/// The runs of an account whose sent orders all went to `gateway`: the sessions that venue can be
/// asked about. A session traded at another venue, before a routing switch, is unknown to this one
/// and comparing it would only report differences that are not there.
pub async fn venue_runs(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    gateway: GatewayKind,
) -> Result<Vec<RunId>, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT i.run_id FROM desk.order_intent i
           JOIN desk.run_clock c USING (tenant_id, run_id)
          WHERE i.tenant_id = $1 AND i.account_id = $2
            AND EXISTS (SELECT 1 FROM desk.dispatch_attempt a
                         WHERE a.tenant_id = i.tenant_id AND a.intent_id = i.intent_id)
          GROUP BY i.run_id HAVING bool_and(i.gateway = $3)
          ORDER BY 1",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .bind(gateway.as_str())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ids.into_iter().map(RunId::from_uuid).collect())
}

/// OpenAPI `RoutingSwitch`: where a paper account's orders go after `activateConnection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingSwitch {
    pub account_id: AccountId,
    pub connection_id: ConnectionId,
    pub environment: Environment,
    pub gateway: GatewayKind,
    /// False when the account already routed there.
    pub changed: bool,
}

#[derive(Debug, Clone)]
pub struct SwitchInput {
    pub connection: ConnectionId,
    /// 10 to 500 characters.
    pub reason: String,
    pub user: UserId,
    pub idempotency_key: String,
    pub request_hash: String,
    /// False when the caller skipped the venue read because the account already routed there:
    /// the switch then refuses if routing changed in between (checked under the account lock).
    pub fresh_read: bool,
}

fn conflict(message: impl Into<String>) -> StorageError {
    StorageError::Api(ApiError::new(ErrorCode::Conflict, message))
}

/// The refusal of a switch to Alpaca paper while another desk account routes there (V-11).
pub const ALPACA_PAPER_TAKEN: &str = "Another desk account already routes its orders to this \
     install's Alpaca paper account, which serves one desk account only. Switch that account back \
     to the simulator first.";

/// The advisory lock that serializes every switch to Alpaca paper, across tenants.
const ALPACA_PAPER_SWITCH_LOCK: i64 = 0x6465_736b_0a11;

/// Whether a desk account other than the one of `connection` routes to Alpaca paper, in any
/// tenant (0021 `desk.alpaca_paper_taken`: a boolean only, nothing about the other account).
/// Call it inside the switch's own transaction, after [`lock_alpaca_paper_switches`].
pub async fn alpaca_paper_taken(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar("SELECT desk.alpaca_paper_taken($1)")
        .bind(connection.as_uuid())
        .fetch_one(&mut **tx)
        .await?)
}

/// Takes the transaction-scoped lock of switches to Alpaca paper: two tenants switching at the
/// same instant are taken one after the other (the second is retried by the serializable
/// transaction and then sees the first).
async fn lock_alpaca_paper_switches(tx: &mut Tx<'_>) -> Result<(), StorageError> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(ALPACA_PAPER_SWITCH_LOCK)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

fn switch_scope(connection: ConnectionId) -> String {
    format!("connection.activate:{connection}")
}

/// The stored answer to this key, if the request was already carried out.
pub async fn switch_replay(
    tx: &mut Tx<'_>,
    input: &SwitchInput,
) -> Result<Option<RoutingSwitch>, StorageError> {
    let scope = switch_scope(input.connection);
    match idempotency::lookup(tx, &scope, &input.idempotency_key, &input.request_hash).await? {
        Lookup::Miss => Ok(None),
        Lookup::Hit { body, .. } => serde_json::from_value(body)
            .map(Some)
            .map_err(|e| StorageError::Conflict(format!("stored response: {e}"))),
        Lookup::Conflict => Err(StorageError::Api(ApiError::new(
            ErrorCode::IdempotencyConflict,
            "Idempotency-Key was already used with a different request.",
        ))),
    }
}

/// The venue a switch to this connection would route to. Only the local simulator and a set-up
/// Alpaca paper connection qualify; nothing live ever does.
pub fn switch_target(connection: &ConnectionDto) -> Result<GatewayKind, StorageError> {
    let live_draft = connection
        .draft
        .as_ref()
        .is_some_and(|d| d.environment != "Paper");
    if connection.environment != Environment::Paper || live_draft {
        return Err(StorageError::Api(ApiError::new(
            ErrorCode::LiveDisabled,
            crate::seed::LIVE_DISABLED_REASON,
        )));
    }
    match connection.gateway() {
        GatewayKind::Simulator => Ok(GatewayKind::Simulator),
        GatewayKind::AlpacaPaper if connection.support_status == "withdrawn" => {
            Err(conflict("This connection was withdrawn."))
        }
        GatewayKind::AlpacaPaper if connection.draft.is_none() => Err(conflict(
            "Save the Alpaca paper setup before switching to it.",
        )),
        GatewayKind::AlpacaPaper => Ok(GatewayKind::AlpacaPaper),
        GatewayKind::RobinhoodMcp => Err(invalid(
            "Order routing switches between the local simulator and Alpaca paper only.",
        )),
        // Unreachable for a paper connection; live routing is never switched here.
        GatewayKind::AlpacaLive => Err(StorageError::Api(ApiError::new(
            ErrorCode::LiveDisabled,
            crate::seed::LIVE_DISABLED_REASON,
        ))),
    }
}

/// Everything of an account that belongs to the venue it routes to now.
/// The reference of the break the paper worker opens on a desk account routed to Alpaca paper
/// that it does not serve (V-11; `account_worker::UNSERVED_PAPER_REF`).
const UNSERVED_PAPER_REF: &str = "binding:alpaca_paper:unserved";

async fn open_at_venue(
    tx: &mut Tx<'_>,
    account: AccountId,
    ignored_break: Option<&str>,
) -> Result<Vec<String>, StorageError> {
    let mut open = describe(&venue_counts(tx, account, ignored_break).await?);
    // Only the venue being left can compare its own session again.
    if crate::reconcile::awaits_venue_recheck(tx, account).await? {
        open.push("a written-off venue difference still to be compared again".into());
    }
    Ok(open)
}

fn describe(counts: &[(i64, &'static str)]) -> Vec<String> {
    counts
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}{}", if *n == 1 { "" } else { "s" }))
        .collect()
}

/// Open positions, working or unsent orders, held reservations and open critical breaks, in that
/// order.
async fn venue_counts(
    tx: &mut Tx<'_>,
    account: AccountId,
    ignored_break: Option<&str>,
) -> Result<[(i64, &'static str); 4], StorageError> {
    let sql = format!(
        "SELECT
           GREATEST(
             (SELECT count(*) FROM desk.position_episode
               WHERE tenant_id = desk.current_tenant() AND account_id = $1
                 AND (state <> 'closed' OR held_qty > 0)),
             (SELECT count(DISTINCT instrument_id) FROM desk.lot
               WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND quantity_open > 0)),
           (SELECT count(*) FROM desk.order_intent i
             WHERE i.tenant_id = desk.current_tenant() AND i.account_id = $1
               AND (i.state IN {LIVE_STATES}
                    OR EXISTS (SELECT 1 FROM desk.outbox o
                                WHERE o.tenant_id = i.tenant_id AND o.intent_id = i.intent_id
                                  AND o.published_at IS NULL))),
           (SELECT count(*) FROM desk.risk_reservation
             WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND state = 'held'),
           (SELECT count(*) FROM desk.reconciliation_break
             WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND status = 'open'
               AND severity = 'critical'
               AND ($2::text IS NULL OR details->>'ref' IS DISTINCT FROM $2))"
    );
    let (positions, orders, reservations, breaks): (i64, i64, i64, i64) = sqlx::query_as(&sql)
        .bind(account.as_uuid())
        .bind(ignored_break)
        .fetch_one(&mut **tx)
        .await?;
    Ok([
        (positions, "open position"),
        (orders, "working or unsent order"),
        (reservations, "open reservation"),
        (breaks, "open critical break"),
    ])
}

/// What an account still holds or has working at its venue: open positions or lots, live or
/// unsent orders, held reservations. Breaks are not exposure. A worker never gives up an account
/// with exposure because its venue binding changed: stops, exits and fills must keep being served.
pub async fn open_exposure(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
) -> Result<Vec<String>, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let open = venue_counts(&mut tx, account, None).await?;
    tx.commit().await?;
    Ok(describe(&open[..3]))
}

async fn filled_on_shared_venue(tx: &mut Tx<'_>, account: AccountId) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.execution
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND source <> 'simulation')",
    )
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?)
}

async fn switch_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    input: &SwitchInput,
) -> Result<RoutingSwitch, StorageError> {
    if let Some(done) = switch_replay(tx, input).await? {
        return Ok(done);
    }
    let connection = get(tx, input.connection).await?;
    let target = switch_target(&connection)?;
    // V-11: the install's Alpaca paper account serves one desk account; a second one would be
    // silently unserved. Checked in this transaction, under a lock all such switches take.
    if target == GatewayKind::AlpacaPaper {
        lock_alpaca_paper_switches(tx).await?;
        if alpaca_paper_taken(tx, input.connection).await? {
            return Err(conflict(ALPACA_PAPER_TAKEN));
        }
    }
    // The account row serializes the switch with entry admission and with writer takeovers.
    let (account, env): (Uuid, String) = sqlx::query_as(
        "SELECT a.account_id, a.environment::text FROM desk.account a
           JOIN desk.broker_connection c USING (tenant_id, account_id, environment)
          WHERE c.tenant_id = $1 AND c.connection_id = $2
            FOR UPDATE OF a",
    )
    .bind(tenant.as_uuid())
    .bind(input.connection.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let account = AccountId::from_uuid(account);
    let env: Environment = env.parse()?;
    // Refuses a live account.
    let changed = gateway_for_account(tx, account, env).await? != target;
    if changed && !input.fresh_read {
        return Err(conflict(
            "Order routing changed while this switch was checked. Try again.",
        ));
    }
    if changed {
        // F: the break that says the account is unserved on Alpaca paper resolves only once it
        // routes elsewhere, so it never holds back the way back to the simulator.
        let ignored = (target == GatewayKind::Simulator).then_some(UNSERVED_PAPER_REF);
        let open = open_at_venue(tx, account, ignored).await?;
        if !open.is_empty() {
            return Err(conflict(format!(
                "Order routing cannot change while the account has {}.",
                open.join(", ")
            )));
        }
        // Loss limits read a shared venue's books in wall time; the simulator's session clock
        // would not see its own losses after them (`limits::as_of`).
        if target == GatewayKind::Simulator && filled_on_shared_venue(tx, account).await? {
            return Err(conflict(
                "Order routing cannot return to the simulator: this account has fills from a \
                 shared paper venue.",
            ));
        }
        // The simulator connection wins the routing (SC-3): withdrawing it is the switch to
        // Alpaca, restoring it the way back. The Alpaca connection stays as it is.
        let status = if target == GatewayKind::Simulator {
            "paper_tested"
        } else {
            "withdrawn"
        };
        sqlx::query(
            "UPDATE desk.broker_connection SET support_status = $3, updated_at = now()
              WHERE tenant_id = $1 AND account_id = $2 AND environment = 'paper'
                AND broker = 'simulator'",
        )
        .bind(tenant.as_uuid())
        .bind(account.as_uuid())
        .bind(status)
        .execute(&mut **tx)
        .await?;
        if gateway_for_account(tx, account, env).await? != target {
            return Err(conflict("The account has no connection to route to."));
        }
        // Written here, not through `activity::log`, to record who switched.
        sqlx::query(
            "INSERT INTO desk.activity (tenant_id, occurred_at, kind, message, actor, environment)
             VALUES ($1, now(), 'Broker', $2, $3, 'paper')",
        )
        .bind(tenant.as_uuid())
        .bind(format!(
            "Order routing switched to {}: {}",
            if target == GatewayKind::Simulator {
                "Local simulator"
            } else {
                "Alpaca paper"
            },
            input.reason.trim()
        ))
        .bind(input.user.to_string())
        .execute(&mut **tx)
        .await?;
    }
    let done = RoutingSwitch {
        account_id: account,
        connection_id: input.connection,
        environment: env,
        gateway: target,
        changed,
    };
    let body = serde_json::to_value(&done)
        .map_err(|e| domain::error::DomainError::Invalid(e.to_string()))?;
    idempotency::store(
        tx,
        tenant,
        &switch_scope(input.connection),
        &input.idempotency_key,
        &input.request_hash,
        200,
        &body,
    )
    .await?;
    Ok(done)
}

/// Routes a paper account's orders to the venue of `input.connection`, in one serializable
/// transaction: refused while anything is open at the venue it routes to now. Whether Alpaca can
/// be reached is the caller's check, made before. The writer lease is left alone: a worker of the
/// old venue releases it at its next renewal and the new venue's worker takes it once it lapses.
pub async fn switch_routing(
    pool: &PgPool,
    tenant: TenantId,
    input: SwitchInput,
) -> Result<RoutingSwitch, StorageError> {
    let length = input.reason.trim().chars().count();
    if length < 10 || input.reason.chars().count() > 500 {
        return Err(invalid("Reason must be 10 to 500 characters."));
    }
    tx::with_retry(pool, tenant, move |tx| {
        let input = input.clone();
        async move { switch_tx(tx, tenant, &input).await }.boxed()
    })
    .await
}

/// The paper book's tiles ([`list_in`] with `Environment::Paper`).
pub async fn list(tx: &mut Tx<'_>) -> Result<Vec<ConnectionDto>, StorageError> {
    list_in(tx, Environment::Paper).await
}

/// One tile per broker of one book, in prototype order.
/// * Paper (the reference's Broker connections screen, unchanged): simulator, Alpaca, Robinhood
///   MCP, each the paper connection where one exists (the seeded Robinhood MCP tile is the live
///   account's design-preview connection, as before).
/// * Live: only the live account's own connections, e.g. the live Alpaca connection live-access
///   step 1 creates (and the Robinhood MCP preview). Never a paper connection.
pub async fn list_in(
    tx: &mut Tx<'_>,
    environment: Environment,
) -> Result<Vec<ConnectionDto>, StorageError> {
    let sql = format!(
        "{SELECT} AND ($1 = 'paper' OR c.environment = 'live')
          ORDER BY array_position(ARRAY['simulator','alpaca','robinhood_mcp'], c.broker),
                   c.environment, a.created_at, c.connection_id"
    );
    let mut tiles: Vec<ConnectionDto> = sqlx::query(&sql)
        .bind(environment.as_str())
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .map(from_row)
        .collect::<Result<_, _>>()?;
    tiles.dedup_by(|a, b| a.broker == b.broker);
    Ok(tiles)
}

pub async fn get(tx: &mut Tx<'_>, id: ConnectionId) -> Result<ConnectionDto, StorageError> {
    let sql = format!("{SELECT} AND c.connection_id = $1");
    sqlx::query(&sql)
        .bind(id.as_uuid())
        .fetch_optional(&mut **tx)
        .await?
        .map(from_row)
        .transpose()?
        .ok_or(StorageError::NotFound("connection"))
}

fn invalid(message: &str) -> StorageError {
    StorageError::Api(ApiError::new(ErrorCode::Validation, message))
}

fn validate(d: &ConnectionDraft) -> Result<(), StorageError> {
    if !matches!(d.environment.as_str(), "Paper" | "Live") {
        return Err(invalid("Choose the Paper or Live environment."));
    }
    if d.alias.trim().is_empty() || d.alias.chars().count() > 72 {
        return Err(invalid("Enter an account alias."));
    }
    if !d
        .credential_ref
        .strip_prefix("vault:")
        .is_some_and(|rest| !rest.is_empty())
    {
        return Err(invalid(
            "Enter a vault credential reference that starts with vault:.",
        ));
    }
    let safe = url::Url::parse(&d.endpoint).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https")
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
    });
    if !safe {
        return Err(invalid(
            "Use an HTTP(S) base URL without embedded credentials or query parameters.",
        ));
    }
    Ok(())
}

/// Saves an integration draft. The connection's environment and support status do not change.
pub async fn save_draft(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    id: ConnectionId,
    draft: &ConnectionDraft,
) -> Result<ConnectionDto, StorageError> {
    let current = get(tx, id).await?;
    if current.broker == "simulator" {
        return Err(invalid("The local simulator needs no setup."));
    }
    validate(draft)?;
    sqlx::query(
        "UPDATE desk.broker_connection
            SET alias = $3, credential_ref = $4, endpoint = $5,
                config = jsonb_set(config, '{draft}', $6), updated_at = now()
          WHERE tenant_id = $1 AND connection_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .bind(draft.alias.trim())
    .bind(&draft.credential_ref)
    .bind(&draft.endpoint)
    .bind(
        serde_json::to_value(draft)
            .map_err(|e| domain::error::DomainError::Invalid(e.to_string()))?,
    )
    .execute(&mut **tx)
    .await?;
    crate::activity::log(
        tx,
        tenant,
        "Broker",
        &format!("{} · Setup draft saved", current.name),
        Utc::now(),
        Some(current.environment),
    )
    .await?;
    get(tx, id).await
}

/// When the account worker last completed a read of this connection's venue, if that was within
/// the last `max_age_secs` seconds.
pub async fn worker_read_since(
    tx: &mut Tx<'_>,
    connection: uuid::Uuid,
    max_age_secs: u32,
) -> Result<Option<chrono::DateTime<chrono::Utc>>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT updated_at FROM desk.broker_cursor
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND stream = 'reconcile'
            AND updated_at > clock_timestamp() - make_interval(secs => $2)",
    )
    .bind(connection)
    .bind(f64::from(max_age_secs))
    .fetch_optional(&mut **tx)
    .await?)
}
