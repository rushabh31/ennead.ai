//! Live-readiness W0 (frozen signatures), filled by P2. `desk.venue_health` (migration 0031): a
//! running count of failed reads of an account's venue (design M2). The account worker records
//! every venue read; [`UNREADABLE_AFTER`] failures in a row open a critical `venue_unreadable`
//! break (entries blocked, exits route). desk-api reads [`state`] for the health live block.
//! `last_error` is a short reason (at most [`MAX_ERROR_LEN`] chars), never key material.
//!
//! The failure count and the break travel in one transaction: the failure that reaches
//! [`UNREADABLE_AFTER`] opens the critical `venue_unreadable` break (reference [`BREAK_REF`]); the
//! next successful read resolves it. The break blocks entries (admission and send read it, and
//! [`crate::live_access::check_entry`] refuses `LIVE_DISABLED` while it is open); stops, exits and
//! flatten route as before.
use crate::tx::{self, Tx};
use crate::{positions, StorageError};
use chrono::{DateTime, Utc};
use domain::enums::Environment;
use domain::ids::{AccountId, TenantId};
use futures::FutureExt;
use sqlx::PgPool;

/// Consecutive failed reads that open the `venue_unreadable` break.
pub const UNREADABLE_AFTER: i32 = 3;
/// Longest stored `last_error` (the column CHECK); longer reasons are truncated by the writer.
pub const MAX_ERROR_LEN: usize = 500;

/// One account's row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VenueHealth {
    pub account_id: AccountId,
    pub consecutive_failures: i32,
    pub last_ok_at: Option<DateTime<Utc>>,
    pub last_error_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

impl VenueHealth {
    /// True once [`UNREADABLE_AFTER`] reads in a row failed.
    pub fn unreadable(&self) -> bool {
        self.consecutive_failures >= UNREADABLE_AFTER
    }

    /// LS2-2: whether the venue was read successfully within `max_age` of `now` (`now` is the
    /// caller's wall clock; this code reads none). Never read OK, or read OK in the future of
    /// `now` by more than `max_age`, is not fresh (fail closed). The bound is
    /// `2 x DESK_RECONCILE_SECS`, passed in by the caller.
    pub fn fresh(&self, now: DateTime<Utc>, max_age: std::time::Duration) -> bool {
        let Ok(max) = chrono::Duration::from_std(max_age) else {
            return false;
        };
        self.last_ok_at
            .is_some_and(|ok| now - ok <= max && ok - now <= max)
    }
}

/// The `details.ref` of the `venue_unreadable` break.
pub const BREAK_REF: &str = "live_venue:health";

type Row = (
    i32,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<String>,
);

fn health(account: AccountId, row: Row) -> VenueHealth {
    VenueHealth {
        account_id: account,
        consecutive_failures: row.0,
        last_ok_at: row.1,
        last_error_at: row.2,
        last_error: row.3,
    }
}

/// Longest venue error text that is logged or stored by the worker (after [`scrub`]).
pub const SCRUBBED_LEN: usize = 200;

/// Removes every secret value from venue error text and bounds its length to [`SCRUBBED_LEN`]
/// chars. A venue (or a stub) may echo request headers (`APCA-API-KEY-ID`, `APCA-API-SECRET-KEY`)
/// in an error body; the live key id and secret must never reach a log line, `venue_health` or a
/// break's details. Empty secrets are ignored. Also redacts the values of any `APCA-*` header the
/// text echoes, whatever they are.
pub fn scrub(message: &str, secrets: &[&str]) -> String {
    let mut out = message.to_owned();
    for secret in secrets.iter().filter(|s| !s.is_empty()) {
        out = out.replace(secret, "[redacted]");
    }
    let mut cleaned = String::with_capacity(out.len());
    let mut rest = out.as_str();
    while let Some(at) = rest.to_ascii_uppercase().find("APCA-API-") {
        cleaned.push_str(&rest[..at]);
        let tail = &rest[at..];
        // The header name, then its separator and value up to the end of the line/quote/comma.
        let name_end = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .unwrap_or(tail.len());
        cleaned.push_str(&tail[..name_end]);
        let after = &tail[name_end..];
        let value_start = after
            .find(|c: char| !matches!(c, ':' | '=' | ' ' | '"' | '\''))
            .unwrap_or(after.len());
        cleaned.push_str(&after[..value_start]);
        let value = &after[value_start..];
        let value_end = value
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | '}'))
            .unwrap_or(value.len());
        if value_end > 0 {
            cleaned.push_str("[redacted]");
        }
        rest = &value[value_end..];
    }
    cleaned.push_str(rest);
    cleaned.chars().take(SCRUBBED_LEN).collect()
}

/// A reason short enough for the column CHECK, without control characters.
fn clip(error: &str) -> String {
    error
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_ERROR_LEN)
        .collect()
}

/// A successful venue read at `at` (wall clock): resets the failure count and resolves the
/// `venue_unreadable` break.
pub async fn record_ok(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    at: DateTime<Utc>,
) -> Result<(), StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move {
            sqlx::query(
                "INSERT INTO desk.venue_health (tenant_id, account_id, consecutive_failures, last_ok_at)
                 VALUES (desk.current_tenant(), $1, 0, $2)
                 ON CONFLICT (tenant_id, account_id) DO UPDATE
                   SET consecutive_failures = 0, last_ok_at = excluded.last_ok_at",
            )
            .bind(account.as_uuid())
            .bind(at)
            .execute(&mut **tx)
            .await?;
            positions::resolve_break(
                tx,
                account,
                domain::live::break_kind::VENUE_UNREADABLE,
                BREAK_REF,
                "the live broker could be read again",
            )
            .await
        }
        .boxed()
    })
    .await
}

/// A failed venue read at `at` (wall clock) with a short, credential-free reason. Returns the
/// row after the update; the failure that reaches [`UNREADABLE_AFTER`] opens the critical
/// `venue_unreadable` break in the same transaction (an open one is left as it is).
pub async fn record_failure(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    at: DateTime<Utc>,
    error: &str,
) -> Result<VenueHealth, StorageError> {
    let error = clip(error);
    tx::with_retry(pool, tenant, move |tx| {
        let error = error.clone();
        async move {
            let row: Row = sqlx::query_as(
                "INSERT INTO desk.venue_health (tenant_id, account_id, consecutive_failures,
                                                last_error_at, last_error)
                 VALUES (desk.current_tenant(), $1, 1, $2, $3)
                 ON CONFLICT (tenant_id, account_id) DO UPDATE
                   SET consecutive_failures = desk.venue_health.consecutive_failures + 1,
                       last_error_at = excluded.last_error_at, last_error = excluded.last_error
                 RETURNING consecutive_failures, last_ok_at, last_error_at, last_error",
            )
            .bind(account.as_uuid())
            .bind(at)
            .bind(&error)
            .fetch_one(&mut **tx)
            .await?;
            let health = health(account, row);
            if health.unreadable() {
                let env: String = sqlx::query_scalar(
                    "SELECT environment::text FROM desk.account
                      WHERE tenant_id = desk.current_tenant() AND account_id = $1",
                )
                .bind(account.as_uuid())
                .fetch_optional(&mut **tx)
                .await?
                .ok_or(StorageError::NotFound("account"))?;
                let env: Environment = env.parse()?;
                let opened = positions::open_break(
                    tx,
                    tenant,
                    account,
                    env,
                    domain::live::break_kind::VENUE_UNREADABLE,
                    domain::live::break_kind::CRITICAL,
                    BREAK_REF,
                    serde_json::json!({
                        "problem": "The live broker could not be read several times in a row.",
                        "consecutive_failures": health.consecutive_failures,
                        "last_error": health.last_error,
                    }),
                )
                .await?;
                if opened {
                    crate::alerts::append_tx(
                        tx,
                        &crate::alerts::NewAlert {
                            account_id: account,
                            kind: crate::alerts::kind::VENUE_UNREADABLE,
                            severity: crate::alerts::AlertSeverity::Critical,
                            payload: serde_json::json!({
                                "consecutive_failures": health.consecutive_failures,
                            }),
                        },
                    )
                    .await?;
                }
            }
            Ok(health)
        }
        .boxed()
    })
    .await
}

/// The account's row, `None` when its venue was never read.
pub async fn state(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
) -> Result<Option<VenueHealth>, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let out = state_tx(&mut tx, account).await?;
    tx.commit().await?;
    Ok(out)
}

/// [`state`] inside the caller's transaction (admission, health).
pub async fn state_tx(
    tx: &mut Tx<'_>,
    account: AccountId,
) -> Result<Option<VenueHealth>, StorageError> {
    let row: Option<Row> = sqlx::query_as(
        "SELECT consecutive_failures, last_ok_at, last_error_at, last_error
           FROM desk.venue_health
          WHERE tenant_id = desk.current_tenant() AND account_id = $1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(|r| health(account, r)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn scrub_removes_the_secrets_echoed_headers_and_bounds_the_length() {
        let text = "401 {\"echo\": \"APCA-API-KEY-ID: PKLIVE123\", \"h\": \"apca-api-secret-key=s3cr3t\"} key PKLIVE123 sec s3cr3t";
        let out = scrub(text, &["PKLIVE123", "s3cr3t"]);
        assert!(
            !out.contains("PKLIVE123") && !out.contains("s3cr3t"),
            "{out}"
        );
        // Header values are redacted even when the secret is not supplied.
        let out = scrub(text, &[]);
        assert!(
            !out.contains("PKLIVE123: ") && !out.contains("=s3cr3t"),
            "{out}"
        );
        assert!(scrub(&"x".repeat(1000), &[]).chars().count() == SCRUBBED_LEN);
        assert_eq!(scrub("plain", &["", "k"]), "plain");
    }

    fn health(last_ok: Option<DateTime<Utc>>) -> VenueHealth {
        VenueHealth {
            account_id: AccountId::new_v4(),
            consecutive_failures: 0,
            last_ok_at: last_ok,
            last_error_at: None,
            last_error: None,
        }
    }

    #[test]
    fn freshness_needs_a_recent_ok_read() {
        let now = Utc.with_ymd_and_hms(2026, 12, 2, 15, 0, 0).unwrap();
        let bound = std::time::Duration::from_secs(60);
        let ago = |s| Some(now - chrono::Duration::seconds(s));
        assert!(health(ago(0)).fresh(now, bound));
        assert!(health(ago(60)).fresh(now, bound));
        assert!(!health(ago(61)).fresh(now, bound));
        assert!(!health(None).fresh(now, bound));
        assert!(!health(ago(-61)).fresh(now, bound));
    }
}
