//! Overnight-paper design 9 and 10 (slice N-P0, migration 0039): the database half of "paper only".
//! A live run or order intent can never hold overnight, an intent takes its run's flag, the flag is
//! never cleared, a second session needs a paper overnight run, and the new tables are
//! tenant-scoped and append-only. Writes run as `desk_worker` / `desk_api`; the owner pool only
//! seeds and inspects.
use domain::enums::{FixtureId, PaceMode, RunVariant};
use domain::ids::RunId;
use domain::time::SystemClock;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::research::{self, StartRunInput};
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::tx;

fn repo(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

struct Desk {
    owner: PgPool,
    api: PgPool,
    worker: PgPool,
    t: SeededTenant,
}

async fn desk(owner: PgPool) -> Desk {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;
    Desk {
        owner,
        api,
        worker,
        t,
    }
}

impl Desk {
    /// A paper fixture run (the flag is set by hand below; no code path sets it yet).
    async fn run(&self, key: &str) -> RunId {
        research::start_run(
            &self.api,
            self.t.ids.tenant,
            &repo("fixtures"),
            &repo("strategies"),
            StartRunInput {
                mandate_id: self.t.ids.mandate,
                fixture: FixtureId::EarningsSession,
                variant: RunVariant::FullTeam,
                pace_mode: PaceMode::Seed,
                trigger: "test".into(),
                seed: 42,
                idempotency_key: format!("overnight-{key}"),
                request_hash: "h".into(),
                evaluation: None,
            },
            &SystemClock,
        )
        .await
        .unwrap()
        .run_id
    }

    /// Runs `sql` as the worker in the tenant's scope, binding the run id as `$1`.
    async fn worker(&self, sql: &str, run: RunId) -> Result<(), sqlx::Error> {
        let mut t = tx::scoped(&self.worker, self.t.ids.tenant).await.unwrap();
        sqlx::query(sql)
            .bind(run.as_uuid())
            .execute(&mut *t)
            .await?;
        t.commit().await
    }

    async fn text(&self, sql: &str, run: RunId) -> String {
        sqlx::query_scalar(sql)
            .bind(run.as_uuid())
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    /// Flips a run to the seeded live account (test setup, as the owner).
    async fn make_live(&self, run: RunId) {
        sqlx::query(
            "UPDATE desk.workflow_run SET environment = 'live', account_id = $2 WHERE run_id = $1",
        )
        .bind(run.as_uuid())
        .bind(self.t.ids.live_account.as_uuid())
        .execute(&self.owner)
        .await
        .unwrap();
    }
}

const SET_FLAG: &str = "UPDATE desk.workflow_run SET hold_overnight = true
                         WHERE tenant_id = desk.current_tenant() AND run_id = $1";

const INTENT: &str = "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
       client_order_id, kind, side, order_type, run_id, mandate_id, decision_digest,
       strategy_digest, instrument_id, quantity, stop_usd, fee_cap_usd, expires_at, state,
       leaves_qty, gateway)
     SELECT r.tenant_id, r.account_id, r.environment, gen_random_uuid(),
            'overnight-' || gen_random_uuid(), 'protective', 'sell', 'stop', r.run_id, r.mandate_id,
            'sha256:x', 'sha256:x', 'AAPL', 1, 30.00, 1, now(), 'ready', 1, 'alpaca_paper'
       FROM desk.workflow_run r WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1";

const SESSION: &str = "INSERT INTO desk.run_session (tenant_id, run_id, environment, session_no,
       session_date, session_start, last_bar)
     VALUES (desk.current_tenant(), $1, 'live', {no}, DATE '2026-12-01' + {no},
       TIMESTAMPTZ '2026-12-01T14:30:00Z' + make_interval(days => {no}), 389)";

fn session(no: u32) -> String {
    SESSION.replace("{no}", &no.to_string())
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_live_run_can_never_hold_overnight(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.run("live-run").await;
    d.make_live(run).await;
    let err = d.worker(SET_FLAG, run).await.unwrap_err();
    assert!(
        err.to_string().contains("workflow_run_overnight_paper"),
        "{err}"
    );
    // A live intent carrying the flag itself is refused too.
    let err = d
        .worker(
            &INTENT
                .replace("'alpaca_paper'", "'alpaca_live'")
                .replace(
                    "leaves_qty, gateway)",
                    "leaves_qty, gateway, hold_overnight)",
                )
                .replace("1, 'alpaca_live'", "1, 'alpaca_live', true"),
            run,
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("order_intent_overnight_paper"),
        "{err}"
    );
    let named: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_constraint WHERE conname IN
           ('workflow_run_overnight_paper','order_intent_overnight_paper',
            'run_session_overnight_paper')",
    )
    .fetch_one(&d.owner)
    .await
    .unwrap();
    assert_eq!(named, 3);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_intent_takes_its_runs_flag_and_the_flag_is_never_cleared(pool: PgPool) {
    let d = desk(pool).await;
    let intraday = d.run("intraday").await;
    d.worker(INTENT, intraday).await.unwrap();
    let flags =
        "SELECT string_agg(hold_overnight::text, ',') FROM desk.order_intent WHERE run_id = $1";
    assert_eq!(d.text(flags, intraday).await, "false");

    let overnight = d.run("overnight").await;
    d.worker(SET_FLAG, overnight).await.unwrap();
    d.worker(INTENT, overnight).await.unwrap();
    assert_eq!(d.text(flags, overnight).await, "true");

    for sql in [
        "UPDATE desk.workflow_run SET hold_overnight = false
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
        "UPDATE desk.order_intent SET hold_overnight = false
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    ] {
        let err = d.worker(sql, overnight).await.unwrap_err();
        assert!(err.to_string().contains("never cleared"), "{err}");
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_second_session_needs_a_paper_overnight_run(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.run("sessions").await;
    // Row 0 is allowed on any run; the environment comes from the run, not the writer.
    d.worker(&session(0), run).await.unwrap();
    assert_eq!(
        d.text(
            "SELECT environment::text FROM desk.run_session WHERE run_id = $1",
            run
        )
        .await,
        "paper"
    );
    let err = d.worker(&session(1), run).await.unwrap_err();
    assert!(err.to_string().contains("does not hold overnight"), "{err}");
    d.worker(SET_FLAG, run).await.unwrap();
    d.worker(&session(1), run).await.unwrap();
    // Append-only: the worker cannot rewrite a session.
    let err = d
        .worker(
            "UPDATE desk.run_session SET last_bar = 200
              WHERE tenant_id = desk.current_tenant() AND run_id = $1",
            run,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("permission denied"), "{err}");

    let live = d.run("live-sessions").await;
    d.make_live(live).await;
    d.worker(&session(0), live).await.unwrap();
    let err = d.worker(&session(1), live).await.unwrap_err();
    assert!(err.to_string().contains("does not hold overnight"), "{err}");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_new_tables_are_tenant_scoped_and_read_only_for_the_api(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.run("tenancy").await;
    d.worker(&session(0), run).await.unwrap();
    let c = d.t.ids.connections[1];
    let mut t = tx::scoped(&d.worker, d.t.ids.tenant).await.unwrap();
    sqlx::query(
        "INSERT INTO desk.corporate_action_read (tenant_id, connection_id, symbol, read_on, read_at)
         VALUES (desk.current_tenant(), $1, 'AAPL', DATE '2026-12-01', now());
         ",
    )
    .bind(c.as_uuid())
    .execute(&mut *t)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.corporate_action (tenant_id, connection_id, symbol, kind, ex_date, read_at)
         VALUES (desk.current_tenant(), $1, 'AAPL', 'cash_dividend', DATE '2026-12-04', now())",
    )
    .bind(c.as_uuid())
    .execute(&mut *t)
    .await
    .unwrap();
    t.commit().await.unwrap();

    let other = second_tenant(&d.owner).await;
    for table in ["run_session", "corporate_action", "corporate_action_read"] {
        let count = |tenant| {
            let api = d.api.clone();
            async move {
                let mut t = tx::scoped_read(&api, tenant).await.unwrap();
                let n: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM desk.{table}"))
                    .fetch_one(&mut *t)
                    .await
                    .unwrap();
                n
            }
        };
        assert_eq!(count(d.t.ids.tenant).await, 1, "{table}");
        assert_eq!(count(other.ids.tenant).await, 0, "{table}");
        let mut t = tx::scoped(&d.api, d.t.ids.tenant).await.unwrap();
        let err = sqlx::query(&format!("DELETE FROM desk.{table}"))
            .execute(&mut *t)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("permission denied"),
            "{table}: {err}"
        );
    }
}
