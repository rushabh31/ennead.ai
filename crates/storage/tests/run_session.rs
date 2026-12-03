//! Overnight-paper design 9 (slice N-D): the session roll. A held overnight run keeps one clock
//! row; at each regular open the roll appends one `desk.run_session` row per session it lived
//! through and moves the clock to the latest. The roll is idempotent per session, catches up
//! after downtime (three missed sessions give three rows), never rolls a flat or intraday run,
//! and is refused to a fenced writer. Writes run as `desk_worker`; the owner pool only seeds the
//! Market run, the position and the flag, and inspects.
use chrono::{DateTime, NaiveDate, Utc};
use domain::enums::{Environment, FixtureId, PaceMode, RunVariant};
use domain::ids::RunId;
use domain::time::SystemClock;
use market::session::TradingSession;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::research::{self, StartRunInput};
use storage::run_session::{self, RunSessionRow, SessionSpec};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::{tx, StorageError};

fn repo(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

fn t(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

/// The entry session: Tuesday 2026-12-01, 09:30 New York.
const ENTRY_OPEN: &str = "2026-12-01T14:30:00Z";

fn spec(date: &str, last_bar: u32) -> SessionSpec {
    SessionSpec {
        date: d(date),
        start: t(&format!("{date}T14:30:00Z")),
        last_bar,
    }
}

struct Desk {
    owner: PgPool,
    worker: PgPool,
    t: SeededTenant,
}

async fn desk(owner: PgPool) -> Desk {
    let t = seeded(&owner).await;
    let worker = role_pool(&owner, "desk_worker").await;
    Desk { owner, worker, t }
}

impl Desk {
    /// A paper Market run on the wall clock at bar 30 of the entry session, its entry filled.
    /// Built from a fixture run turned into a Market run by the owner (test setup only).
    async fn run(&self, key: &str, overnight: bool, held: i64) -> RunId {
        let api = role_pool(&self.owner, "desk_api").await;
        let run = research::start_run(
            &api,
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
                idempotency_key: format!("run-session-{key}"),
                request_hash: "h".into(),
                evaluation: None,
            },
            &SystemClock,
        )
        .await
        .unwrap()
        .run_id;
        let mut o = self.owner.begin().await.unwrap();
        // The run source is frozen by a trigger; the owner lifts it for this one setup update.
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *o)
            .await
            .unwrap();
        for sql in [
            "UPDATE desk.workflow_run SET run_source = 'market', fixture = NULL,
                    market_symbol = 'AAPL', market_connection_id = $2, hold_overnight = $3
              WHERE run_id = $1",
            "UPDATE desk.run_clock SET clock_kind = 'wall', session_start = $4, bar = 30,
                    last_bar = 389, pace_mode = 'stream', pace_ms = 0
              WHERE run_id = $1",
            "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
                    client_order_id, kind, side, order_type, run_id, mandate_id, decision_digest,
                    strategy_digest, instrument_id, quantity, limit_usd, fee_cap_usd, expires_at,
                    state, filled_qty, leaves_qty, gateway)
             SELECT r.tenant_id, r.account_id, r.environment, gen_random_uuid(),
                    'entry-' || gen_random_uuid(), 'entry', 'buy', 'limit', r.run_id, r.mandate_id,
                    'sha256:x', 'sha256:x', 'AAPL', 5, 190.00, 1, now(), 'filled', 5, 0,
                    'alpaca_paper'
               FROM desk.workflow_run r WHERE r.run_id = $1",
        ] {
            sqlx::query(sql)
                .bind(run.as_uuid())
                .bind(self.t.ids.connections[1].as_uuid())
                .bind(overnight)
                .bind(t(ENTRY_OPEN))
                .execute(&mut *o)
                .await
                .unwrap();
            if sql.contains("run_source") {
                sqlx::query("SET LOCAL session_replication_role = origin")
                    .execute(&mut *o)
                    .await
                    .unwrap();
            }
        }
        sqlx::query(
            "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
               mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
               desired_protective_qty, confirmed_protective_qty, state, opened_at)
             SELECT r.tenant_id, gen_random_uuid(), r.account_id, r.environment, r.mandate_id,
                    r.run_id, 'AAPL', 'daily-reversal@1', '{}', $2, $2, $2,
                    CASE WHEN $2 > 0 THEN 'open' ELSE 'closed' END, now()
               FROM desk.workflow_run r WHERE r.run_id = $1",
        )
        .bind(run.as_uuid())
        .bind(held)
        .execute(&mut *o)
        .await
        .unwrap();
        o.commit().await.unwrap();
        run
    }

    async fn epoch(&self) -> i64 {
        storage::lease::acquire(
            &self.worker,
            self.t.ids.tenant,
            self.t.ids.paper_account,
            Environment::Paper,
            "w1",
        )
        .await
        .unwrap()
    }

    async fn roll(&self, epoch: i64, run: RunId, s: &[SessionSpec]) -> Result<u32, StorageError> {
        run_session::roll_fenced(
            &self.worker,
            self.t.ids.tenant,
            self.t.ids.paper_account,
            epoch,
            run,
            s,
        )
        .await
    }

    async fn sessions(&self, run: RunId) -> (Vec<RunSessionRow>, Option<u32>) {
        let mut x = tx::scoped_read(&self.worker, self.t.ids.tenant)
            .await
            .unwrap();
        let rows = run_session::sessions(&mut x, run).await.unwrap();
        let held = run_session::sessions_held(&mut x, run).await.unwrap();
        x.commit().await.unwrap();
        (rows, held)
    }

    /// `(session_start, bar, last_bar, terminal)` of the run's clock.
    async fn clock(&self, run: RunId) -> (DateTime<Utc>, i32, i32, bool) {
        sqlx::query_as(
            "SELECT session_start, bar, last_bar, terminal FROM desk.run_clock WHERE run_id = $1",
        )
        .bind(run.as_uuid())
        .fetch_one(&self.owner)
        .await
        .unwrap()
    }

    async fn tick(&self, epoch: i64, run: RunId, now: &str) -> storage::clock::MarketTick {
        storage::clock::market_tick_fenced(
            &self.worker,
            self.t.ids.tenant,
            self.t.ids.paper_account,
            epoch,
            run,
            t(now),
        )
        .await
        .unwrap()
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn three_missed_sessions_give_three_rows_and_a_repeat_gives_none(pool: PgPool) {
    let desk = desk(pool).await;
    let epoch = desk.epoch().await;
    let run = desk.run("catch-up", true, 5).await;
    // The worker was down Wednesday to Friday; Friday is a half day (close 13:00 New York).
    let missed = [
        spec("2026-12-02", 389),
        spec("2026-12-03", 389),
        spec("2026-12-04", 209),
    ];
    assert_eq!(desk.roll(epoch, run, &missed).await.unwrap(), 3);
    let (rows, held) = desk.sessions(run).await;
    let dates: Vec<(u32, NaiveDate)> = rows
        .iter()
        .map(|r| (r.session_no, r.session.date))
        .collect();
    assert_eq!(
        dates,
        vec![
            (0, d("2026-12-01")),
            (1, d("2026-12-02")),
            (2, d("2026-12-03")),
            (3, d("2026-12-04")),
        ],
        "row 0 is the entry session, taken from the clock"
    );
    assert_eq!(rows[0].session.start, t(ENTRY_OPEN));
    assert_eq!(rows[0].session.last_bar, 389);
    assert_eq!(held, Some(3));
    assert_eq!(
        desk.clock(run).await,
        (t("2026-12-04T14:30:00Z"), 0, 209, false),
        "the clock is on the latest session, a half day's last bar from the calendar"
    );

    // Idempotent: the same sessions again insert nothing and leave the clock where it is.
    sqlx::query("UPDATE desk.run_clock SET bar = 7 WHERE run_id = $1")
        .bind(run.as_uuid())
        .execute(&desk.owner)
        .await
        .unwrap();
    assert_eq!(desk.roll(epoch, run, &missed).await.unwrap(), 0);
    assert_eq!(desk.sessions(run).await.1, Some(3));
    assert_eq!(desk.clock(run).await.1, 7, "a repeat never resets the bar");

    // One more session rolls exactly one more row.
    let monday = [spec("2026-12-04", 209), spec("2026-12-07", 389)];
    assert_eq!(desk.roll(epoch, run, &monday).await.unwrap(), 1);
    assert_eq!(desk.sessions(run).await.1, Some(4));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_flat_run_never_rolls(pool: PgPool) {
    let desk = desk(pool).await;
    let epoch = desk.epoch().await;
    let run = desk.run("flat", true, 0).await;
    assert_eq!(
        desk.roll(epoch, run, &[spec("2026-12-02", 389)])
            .await
            .unwrap(),
        0
    );
    assert_eq!(desk.sessions(run).await, (vec![], None));
    assert_eq!(desk.clock(run).await.0, t(ENTRY_OPEN));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_intraday_run_never_rolls(pool: PgPool) {
    let desk = desk(pool).await;
    let epoch = desk.epoch().await;
    let run = desk.run("intraday", false, 5).await;
    assert_eq!(
        desk.roll(epoch, run, &[spec("2026-12-02", 389)])
            .await
            .unwrap(),
        0,
        "no error: the driver may offer every Market run the roll"
    );
    assert_eq!(desk.sessions(run).await, (vec![], None));
    assert_eq!(desk.clock(run).await.0, t(ENTRY_OPEN));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_fenced_writer_cannot_roll(pool: PgPool) {
    let desk = desk(pool).await;
    let stale = desk.epoch().await;
    let current = desk.epoch().await;
    let run = desk.run("fenced", true, 5).await;
    let out = desk.roll(stale, run, &[spec("2026-12-02", 389)]).await;
    assert!(matches!(out, Err(StorageError::Fenced)), "{out:?}");
    assert_eq!(desk.sessions(run).await, (vec![], None));
    assert_eq!(desk.clock(run).await.0, t(ENTRY_OPEN));
    assert_eq!(
        desk.roll(current, run, &[spec("2026-12-02", 389)])
            .await
            .unwrap(),
        1
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_entry_session_is_recorded_once(pool: PgPool) {
    let desk = desk(pool).await;
    let run = desk.run("entry", true, 5).await;
    for _ in 0..2 {
        let mut x = tx::scoped(&desk.worker, desk.t.ids.tenant).await.unwrap();
        run_session::open_entry_session(&mut x, run, &spec("2026-12-01", 389))
            .await
            .unwrap();
        x.commit().await.unwrap();
    }
    let (rows, held) = desk.sessions(run).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(held, Some(0));
}

/// Between sessions the clock rests at the last bar and the held run stays open; after the roll
/// a tick three minutes into the new session reads bar 3.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_clock_rests_between_sessions_and_restarts_after_the_roll(pool: PgPool) {
    let desk = desk(pool).await;
    let epoch = desk.epoch().await;
    let run = desk.run("rest", true, 5).await;
    let night = desk.tick(epoch, run, "2026-12-02T03:00:00Z").await;
    assert_eq!((night.bar, night.terminal), (389, false));
    let morning = desk.tick(epoch, run, "2026-12-02T14:31:00Z").await;
    assert_eq!(
        (morning.bar, morning.terminal),
        (389, false),
        "before the roll"
    );
    assert_eq!(
        desk.roll(epoch, run, &[spec("2026-12-02", 389)])
            .await
            .unwrap(),
        1
    );
    let tick = desk.tick(epoch, run, "2026-12-02T14:33:00Z").await;
    assert_eq!(
        (tick.bar, tick.closed_bar, tick.terminal),
        (3, Some(2), false)
    );
}

#[test]
fn only_sessions_that_opened_after_the_clocks_session_are_due() {
    let s = |date: &str, close: &str| TradingSession {
        date: d(date),
        open_at: t(&format!("{date}T14:30:00Z")),
        close_at: t(&format!("{date}T{close}:00Z")),
    };
    let calendar = [
        s("2026-12-01", "21:00"),
        s("2026-12-02", "21:00"),
        s("2026-12-03", "18:00"),
        s("2026-12-04", "21:00"),
    ];
    let due = run_session::due_sessions(&calendar, t(ENTRY_OPEN), t("2026-12-03T14:30:00Z"));
    assert_eq!(due, vec![spec("2026-12-02", 389), spec("2026-12-03", 209)]);
    assert!(
        run_session::due_sessions(&calendar, t(ENTRY_OPEN), t("2026-12-02T14:29:59Z")).is_empty()
    );
}

/// The driver's roll reads the stored venue calendar of the run's connection: sessions that
/// opened since the clock's session and by `now`, never one still to come.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_drivers_roll_takes_the_opened_sessions_of_the_stored_calendar(pool: PgPool) {
    let desk = desk(pool).await;
    let epoch = desk.epoch().await;
    let run = desk.run("calendar", true, 5).await;
    let day = |date: &str| TradingSession {
        date: d(date),
        open_at: t(&format!("{date}T14:30:00Z")),
        close_at: t(&format!("{date}T21:00:00Z")),
    };
    let mut w = tx::scoped(&desk.worker, desk.t.ids.tenant).await.unwrap();
    storage::market_data::record_sessions(
        &mut w,
        desk.t.ids.connections[1],
        &[
            day("2026-12-01"),
            day("2026-12-02"),
            day("2026-12-03"),
            day("2026-12-04"),
        ],
        t("2026-12-01T12:00:00Z"),
    )
    .await
    .unwrap();
    w.commit().await.unwrap();
    let roll = |now: &str| {
        run_session::roll_due_fenced(
            &desk.worker,
            desk.t.ids.tenant,
            desk.t.ids.paper_account,
            epoch,
            run,
            t(now),
        )
    };
    assert_eq!(roll("2026-12-02T03:00:00Z").await.unwrap(), 0, "overnight");
    assert_eq!(roll("2026-12-03T14:31:00Z").await.unwrap(), 2);
    assert_eq!(roll("2026-12-03T14:32:00Z").await.unwrap(), 0);
    assert_eq!(desk.sessions(run).await.1, Some(2));
    assert_eq!(desk.clock(run).await.0, t("2026-12-03T14:30:00Z"));
}
