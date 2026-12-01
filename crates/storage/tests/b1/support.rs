//! Shared by the B1 tests of `storage` and `account-worker`: a fixture run with an approved entry,
//! inserted directly (T1 and run start belong to other tasks). Writes use the `desk_worker` role.
#![allow(dead_code)]
use chrono::{DateTime, Utc};
use domain::enums::Environment;
use domain::ids::{AccountId, IntentId, RunId, TenantId};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use storage::testkit::{role_pool, seeded, SeededTenant};
use uuid::Uuid;

pub struct World {
    /// Superuser pool, for seeding and inspection.
    pub owner: PgPool,
    /// `desk_worker`, so that row-level security and grants are real.
    pub pool: PgPool,
    pub seed: SeededTenant,
}

pub struct Run {
    pub id: RunId,
    pub decision: Uuid,
}

pub struct Entry {
    pub id: IntentId,
    pub client: String,
}

pub fn dec(s: &str) -> Decimal {
    s.parse().expect("decimal")
}

pub fn at(bar: u32) -> DateTime<Utc> {
    "2026-11-20T15:00:00Z"
        .parse::<DateTime<Utc>>()
        .expect("time")
        + chrono::Duration::minutes(i64::from(bar))
}

pub async fn world(owner: PgPool) -> World {
    let seed = seeded(&owner).await;
    let pool = role_pool(&owner, "desk_worker").await;
    World { owner, pool, seed }
}

impl World {
    pub fn tenant(&self) -> TenantId {
        self.seed.ids.tenant
    }

    pub fn account(&self) -> AccountId {
        self.seed.ids.paper_account
    }

    pub const ENV: Environment = Environment::Paper;

    /// A full-team fixture run at `bar` with a proposal in `decision_status` (none when empty).
    pub async fn run(&self, number: u32, bar: u32, decision_status: &str) -> Run {
        let id = RunId::new_v4();
        let revision: i32 =
            sqlx::query_scalar("SELECT active_revision FROM desk.mandate WHERE mandate_id = $1")
                .bind(self.seed.ids.mandate.as_uuid())
                .fetch_one(&self.owner)
                .await
                .expect("mandate");
        let mut tx = storage::tx::scoped(&self.pool, self.tenant())
            .await
            .expect("tx");
        sqlx::query(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
                mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
                idempotency_key, request_hash, created_at)
             VALUES ($1,$2,$3,$4,'paper',$5,$6,'full_team','earnings-session','test','Researching',
                '[]', $7, 'h', $8)",
        )
        .bind(self.tenant().as_uuid())
        .bind(id.as_uuid())
        .bind(format!("R-{number}"))
        .bind(self.account().as_uuid())
        .bind(self.seed.ids.mandate.as_uuid())
        .bind(revision)
        .bind(format!("key-{number}-{id}"))
        .bind(at(0))
        .execute(&mut *tx)
        .await
        .expect("run");
        sqlx::query(
            "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar, pace_mode)
             VALUES ($1,$2,'simulated',$3,$4,'instant')",
        )
        .bind(self.tenant().as_uuid())
        .bind(id.as_uuid())
        .bind(at(0))
        .bind(bar as i32)
        .execute(&mut *tx)
        .await
        .expect("clock");
        let decision = Uuid::new_v4();
        if !decision_status.is_empty() {
            let proposal = json!({
                "instrument_id": "SYN:KITE", "symbol": "KITE",
                "strategy_version": "event-continuation@3",
                "decided_at": "2026-11-20T15:10:00Z", "quantity": 40,
                "limit_price": "50.05", "stop_trigger": "49.50", "cash_reservation": "2003.00",
                "planned_loss": "26.00", "stress_loss": "46.60", "fee_reserve": "1.00"
            });
            sqlx::query(
                "INSERT INTO desk.decision (tenant_id, decision_id, run_id, account_id, environment,
                    mandate_id, mandate_revision, proposal, proposal_digest, authority, status,
                    expires_at, created_at)
                 VALUES ($1,$2,$3,$4,'paper',$5,$6,$7,$8,'approval_required',$9,$10,$11)",
            )
            .bind(self.tenant().as_uuid())
            .bind(decision)
            .bind(id.as_uuid())
            .bind(self.account().as_uuid())
            .bind(self.seed.ids.mandate.as_uuid())
            .bind(revision)
            .bind(proposal)
            .bind(format!("sha256:{}", decision.simple()))
            .bind(decision_status)
            .bind(at(11))
            .bind(at(10))
            .execute(&mut *tx)
            .await
            .expect("decision");
        }
        tx.commit().await.expect("commit");
        Run { id, decision }
    }

    pub async fn epoch(&self) -> i64 {
        sqlx::query_scalar("SELECT writer_epoch FROM desk.account WHERE account_id = $1")
            .bind(self.account().as_uuid())
            .fetch_one(&self.owner)
            .await
            .expect("epoch")
    }

    /// What T1 does for the money: `desk.reserve_entry` for 40 @ 50.05 with a 1.00 fee reserve.
    pub async fn entry(&self, run: &Run) -> Entry {
        let id = Uuid::new_v4();
        let client = format!("desk-{}", id.simple());
        let epoch = self.epoch().await;
        let mut tx = storage::tx::scoped(&self.pool, self.tenant())
            .await
            .expect("tx");
        sqlx::query(
            "SELECT desk.reserve_entry($1,$2,'paper',$3,$4,$5,'sha256:d','sha256:s','SYN:KITE',40,
                50.05, 1.00, clock_timestamp() + interval '24 hours', $6,$7,$8,'simulator')",
        )
        .bind(self.tenant().as_uuid())
        .bind(self.account().as_uuid())
        .bind(epoch)
        .bind(id)
        .bind(&client)
        .bind(self.seed.ids.mandate.as_uuid())
        .bind(run.id.as_uuid())
        .bind(run.decision)
        .execute(&mut *tx)
        .await
        .expect("reserve_entry");
        tx.commit().await.expect("commit");
        Entry {
            id: IntentId::from_uuid(id),
            client,
        }
    }

    /// A single text value, read as the superuser.
    pub async fn text(&self, sql: &str) -> String {
        sqlx::query_scalar::<_, Option<String>>(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
            .unwrap_or_default()
    }

    pub async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
    }

    /// `(available, reserved)` of the paper account.
    pub async fn cash(&self) -> (Decimal, Decimal) {
        sqlx::query_as("SELECT available_usd, reserved_usd FROM desk.account WHERE account_id = $1")
            .bind(self.account().as_uuid())
            .fetch_one(&self.owner)
            .await
            .expect("account")
    }

    /// `(available, reserved)` of the mandate allocation.
    pub async fn allocation(&self) -> (Decimal, Decimal) {
        sqlx::query_as(
            "SELECT available_usd, reserved_usd FROM desk.mandate_allocation WHERE mandate_id = $1",
        )
        .bind(self.seed.ids.mandate.as_uuid())
        .fetch_one(&self.owner)
        .await
        .expect("allocation")
    }

    pub async fn open_breaks(&self) -> Vec<(String, String)> {
        sqlx::query_as(
            "SELECT kind, severity FROM desk.reconciliation_break WHERE status = 'open'
              ORDER BY kind",
        )
        .fetch_all(&self.owner)
        .await
        .expect("breaks")
    }

    pub async fn events(&self, run: &Run, event_type: &str) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM desk.trace_event WHERE run_id = $1 AND event_type = $2",
        )
        .bind(run.id.as_uuid())
        .bind(event_type)
        .fetch_one(&self.owner)
        .await
        .expect("events")
    }

    /// Tape rows `(bar, role, title, detail, qty, price)` of a run.
    pub async fn tape(&self, run: &Run) -> Vec<(i32, i16, String, String, i32, Decimal)> {
        sqlx::query_as(
            "SELECT display_bar, display_role, display_title, display_detail, display_qty,
                    display_price
               FROM desk.trace_event WHERE run_id = $1 AND tape ORDER BY display_bar, seq",
        )
        .bind(run.id.as_uuid())
        .fetch_all(&self.owner)
        .await
        .expect("tape")
    }
}
