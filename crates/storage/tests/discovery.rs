//! Real desk C1 (design 5.5-5.7): discovery policy, progress, scans and candidates, the discovery
//! rows of the connection universe, proposals, and `mandate_symbols`. Handlers run as `desk_api` /
//! `desk_worker`; the owner pool only seeds and inspects. Nothing here touches a real venue.
use calibration::{CalibrationBody, CostModel, MethodParams};
use chrono::{DateTime, NaiveDate, Utc};
use domain::error::ErrorCode;
use domain::ids::{ConnectionId, TenantId};
use market::discovery::DiscoveryPolicy;
use market::Universe;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use std::collections::BTreeMap;
use storage::discovery::{self as disc, CandidateRow, NewScan, Phase};
use storage::market_data as md;
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::{tx, StorageError};
use uuid::Uuid;

fn now() -> DateTime<Utc> {
    "2026-12-01T15:00:00Z".parse().unwrap()
}

fn day(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn syms(s: &[&str]) -> Vec<String> {
    s.iter().map(|s| s.to_string()).collect()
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
    fn tenant(&self) -> TenantId {
        self.t.ids.tenant
    }

    /// The paper account's Alpaca connection.
    fn paper(&self) -> ConnectionId {
        self.t.ids.connections[1]
    }

    /// An Alpaca live connection on the live account (as the superuser).
    async fn live_connection(&self) -> ConnectionId {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO desk.broker_connection (tenant_id, connection_id, account_id, environment,
               broker, display_name, external_account_ref, support_status)
             VALUES ($1, $2, $3, 'live', 'alpaca', 'Alpaca live', $4, 'proposed')",
        )
        .bind(self.tenant().as_uuid())
        .bind(id)
        .bind(self.t.ids.live_account.as_uuid())
        .bind(format!("live:{}", self.tenant()))
        .execute(&self.owner)
        .await
        .unwrap();
        ConnectionId::from_uuid(id)
    }

    async fn owner_list(&self, c: ConnectionId, symbols: &[&str]) {
        let mut t = tx::scoped(&self.api, self.tenant()).await.unwrap();
        md::set_universe(
            &mut t,
            c,
            &Universe::new(symbols.iter().copied()).unwrap(),
            None,
        )
        .await
        .unwrap();
        t.commit().await.unwrap();
    }

    async fn save(&self, c: ConnectionId, p: &DiscoveryPolicy) -> Result<i32, StorageError> {
        let mut t = tx::scoped(&self.api, self.tenant()).await.unwrap();
        let r = disc::save_policy(&mut t, self.tenant(), c, p, self.t.ids.user).await;
        if r.is_ok() {
            t.commit().await.unwrap();
        }
        r
    }

    async fn sync(&self, c: ConnectionId, watch: &[&str]) -> Result<u64, StorageError> {
        self.sync_at(c, watch, now()).await
    }

    async fn sync_at(
        &self,
        c: ConnectionId,
        watch: &[&str],
        at: DateTime<Utc>,
    ) -> Result<u64, StorageError> {
        let mut t = tx::scoped(&self.worker, self.tenant()).await.unwrap();
        let r = disc::sync_discovery_universe_for(&mut t, c, &syms(watch), at, true).await;
        if r.is_ok() {
            t.commit().await.unwrap();
        }
        r
    }

    /// (symbol, origin, enabled), sorted.
    async fn rows(&self, c: ConnectionId) -> Vec<(String, String, bool)> {
        sqlx::query_as(
            "SELECT symbol, origin, enabled FROM desk.market_universe
              WHERE connection_id = $1 ORDER BY symbol",
        )
        .bind(c.as_uuid())
        .fetch_all(&self.owner)
        .await
        .unwrap()
    }

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    async fn record(&self, c: ConnectionId, date: &str, cands: Vec<CandidateRow>) -> Uuid {
        let mut t = tx::scoped(&self.worker, self.tenant()).await.unwrap();
        let id = disc::record_scan(&mut t, c, scan(date, cands))
            .await
            .unwrap();
        t.commit().await.unwrap();
        id
    }
}

fn row(t: &(String, String, bool)) -> (&str, &str, bool) {
    (t.0.as_str(), t.1.as_str(), t.2)
}

fn cand(symbol: &str, rank: i32, eligible: bool, valid_until: Option<&str>) -> CandidateRow {
    CandidateRow {
        symbol: symbol.into(),
        name: None,
        origins: vec!["base".into()],
        rank,
        state: if eligible { "eligible" } else { "skipped" }.into(),
        reason_code: (!eligible).then(|| "ILLIQUID".into()),
        last_price: Some(dec!(101.25)),
        prev_dollar_volume: Some(dec!(5000000.00)),
        spread_bp: Some(dec!(2.5)),
        calibration_id: None,
        strategy_version_id: None,
        score_bp: None,
        ev_net: None,
        es95: None,
        lower_bound: None,
        valid_until: valid_until.map(|s| s.parse().unwrap()),
    }
}

fn scan(date: &str, candidates: Vec<CandidateRow>) -> NewScan {
    NewScan {
        session_date: day(date),
        policy_revision: 0,
        policy: DiscoveryPolicy::default(),
        source_status: BTreeMap::from([("base".to_string(), "ok".to_string())]),
        considered: 45,
        passed_filter: 20,
        calibrated: 5,
        with_edge: 1,
        digest: "sha256:ignored".into(),
        finished_at: now(),
        candidates,
    }
}

fn code(e: StorageError) -> ErrorCode {
    match e {
        StorageError::Api(a) => a.code,
        other => panic!("expected an API error, got {other:?}"),
    }
}

/// Whether `sql` succeeds as `pool` scoped to `tenant`.
async fn attempt(pool: &PgPool, tenant: TenantId, sql: &str) -> bool {
    let mut t = tx::scoped(pool, tenant).await.unwrap();
    let ok = sqlx::query(sql).execute(&mut *t).await.is_ok();
    let _ = t.rollback().await;
    ok
}

// ---------- policy ----------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn policy_defaults_validates_and_bumps_only_on_change(owner: PgPool) {
    let d = desk(owner).await;
    let c = d.paper();
    let mut t = tx::scoped(&d.api, d.tenant()).await.unwrap();
    assert_eq!(
        disc::policy(&mut t, c).await.unwrap(),
        (DiscoveryPolicy::default(), 0)
    );
    t.commit().await.unwrap();

    let ok = DiscoveryPolicy {
        pins: syms(&["AAPL"]),
        excludes: syms(&["TSLA"]),
        ..DiscoveryPolicy::default()
    };
    let bad = [
        DiscoveryPolicy {
            max_watch: 0,
            ..ok.clone()
        },
        DiscoveryPolicy {
            max_watch: 51,
            ..ok.clone()
        },
        DiscoveryPolicy {
            max_new_per_day: 21,
            ..ok.clone()
        },
        DiscoveryPolicy {
            min_price: dec!(0),
            ..ok.clone()
        },
        DiscoveryPolicy {
            max_spread_bp: dec!(0),
            ..ok.clone()
        },
        DiscoveryPolicy {
            min_dollar_volume: dec!(-1),
            ..ok.clone()
        },
        DiscoveryPolicy {
            pins: syms(&["aapl"]),
            ..ok.clone()
        },
        DiscoveryPolicy {
            excludes: syms(&["TOOLONG"]),
            ..ok.clone()
        },
        DiscoveryPolicy {
            excludes: syms(&["AAPL"]),
            ..ok.clone()
        },
    ];
    for p in &bad {
        assert_eq!(
            code(d.save(c, p).await.unwrap_err()),
            ErrorCode::Validation,
            "{p:?}"
        );
    }

    let activity = "SELECT count(*) FROM desk.activity WHERE kind = 'Broker'
                     AND message LIKE '%Discovery policy saved%'";
    assert_eq!(d.save(c, &ok).await.unwrap(), 1);
    assert_eq!(d.save(c, &ok).await.unwrap(), 1, "unchanged: no bump");
    assert_eq!(d.count(activity).await, 1);
    let changed = DiscoveryPolicy {
        max_watch: 30,
        ..ok.clone()
    };
    assert_eq!(d.save(c, &changed).await.unwrap(), 2);
    assert_eq!(d.count(activity).await, 2);
    let mut t = tx::scoped(&d.worker, d.tenant()).await.unwrap();
    assert_eq!(disc::policy(&mut t, c).await.unwrap(), (changed, 2));
}

/// rd_fix2: a live connection with no saved policy reads as off (the owner saves its live terms);
/// once saved it reads as saved.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_unsaved_live_policy_is_off(owner: PgPool) {
    let d = desk(owner).await;
    let live = d.live_connection().await;
    let mut t = tx::scoped(&d.worker, d.tenant()).await.unwrap();
    let (p, rev) = disc::policy(&mut t, live).await.unwrap();
    assert_eq!(rev, 0);
    assert!(!p.enabled);
    assert!(disc::policy(&mut t, d.paper()).await.unwrap().0.enabled);
    t.commit().await.unwrap();
    assert_eq!(d.save(live, &DiscoveryPolicy::default()).await.unwrap(), 1);
    let mut t = tx::scoped(&d.worker, d.tenant()).await.unwrap();
    assert_eq!(
        disc::policy(&mut t, live).await.unwrap(),
        (DiscoveryPolicy::default(), 1)
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn pins_plus_owner_rows_stay_within_the_universe_cap(owner: PgPool) {
    let d = desk(owner).await;
    let c = d.paper();
    let owned: Vec<String> = (0..99)
        .map(|i| {
            format!("A{}", char::from(b'A' + (i / 26) as u8))
                + &char::from(b'A' + (i % 26) as u8).to_string()
        })
        .collect();
    let mut t = tx::scoped(&d.api, d.tenant()).await.unwrap();
    md::set_universe(
        &mut t,
        c,
        &Universe::new(owned.iter().map(String::as_str)).unwrap(),
        None,
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
    // 99 owner rows + 1 new pin = 100: fine; + 2 new pins = 101: refused; an owner symbol as a pin
    // is not counted twice.
    let one = DiscoveryPolicy {
        pins: syms(&["ZZ"]),
        ..DiscoveryPolicy::default()
    };
    assert!(d.save(c, &one).await.is_ok());
    let two = DiscoveryPolicy {
        pins: syms(&["ZZ", "ZY"]),
        ..DiscoveryPolicy::default()
    };
    assert_eq!(
        code(d.save(c, &two).await.unwrap_err()),
        ErrorCode::Validation
    );
    let dup = DiscoveryPolicy {
        pins: vec!["ZZ".into(), owned[0].clone()],
        ..DiscoveryPolicy::default()
    };
    assert!(d.save(c, &dup).await.is_ok());
}

// ---------- state ----------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn state_and_modes_upsert_without_clobbering_each_other(owner: PgPool) {
    let d = desk(owner).await;
    let c = d.paper();
    let mut t = tx::scoped(&d.worker, d.tenant()).await.unwrap();
    disc::record_modes(&mut t, c, "paper", "off", now())
        .await
        .unwrap();
    disc::set_state(
        &mut t,
        c,
        Some(day("2026-12-01")),
        Phase::Backfill,
        5,
        2,
        None,
    )
    .await
    .unwrap();
    let long = "x".repeat(900);
    disc::set_state(
        &mut t,
        c,
        Some(day("2026-12-01")),
        Phase::Failed,
        5,
        3,
        Some(&long),
    )
    .await
    .unwrap();
    disc::record_modes(&mut t, c, "paper+live", "exits_only", now())
        .await
        .unwrap();
    t.commit().await.unwrap();
    let (phase, done, err_len, scan_mode, live_mode): (String, i32, i32, String, String) =
        sqlx::query_as(
            "SELECT phase, done, length(last_error), scan_mode, live_mode FROM desk.discovery_state",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
    assert_eq!(
        (
            phase.as_str(),
            done,
            err_len,
            scan_mode.as_str(),
            live_mode.as_str()
        ),
        ("failed", 3, 500, "paper+live", "exits_only")
    );
    // The API reads it but may not write it.
    assert!(
        !attempt(
            &d.api,
            d.tenant(),
            "UPDATE desk.discovery_state SET done = 0"
        )
        .await
    );
}

// ---------- scans ----------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_accounts_newest_scan_is_found_without_universe_rows(owner: PgPool) {
    let d = desk(owner).await;
    let c = d.paper();
    // A scan that added no symbol: the connection has no universe row at all.
    let id = d
        .record(c, "2026-12-01", vec![cand("MSFT", 1, false, None)])
        .await;
    assert!(d.rows(c).await.is_empty());
    let mut t = tx::scoped(&d.api, d.tenant()).await.unwrap();
    let s = disc::latest_scan_for_account(&mut t, d.t.ids.paper_account)
        .await
        .unwrap()
        .expect("scan");
    assert_eq!(s.scan_id, id);
    assert!(disc::latest_scan_for_account(&mut t, d.t.ids.live_account)
        .await
        .unwrap()
        .is_none());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_scan_is_recorded_once_per_date_with_its_digest(owner: PgPool) {
    let d = desk(owner).await;
    let c = d.paper();
    let cands = vec![
        cand("MSFT", 2, false, None),
        cand("AAPL", 1, true, Some("2026-12-02T21:00:00Z")),
        cand("NVDA", 3, true, Some("2026-12-02T21:00:00Z")),
    ];
    let id = d.record(c, "2026-12-01", cands.clone()).await;
    let again = d
        .record(c, "2026-12-01", vec![cand("SPY", 1, true, None)])
        .await;
    assert_eq!(id, again, "the date's scan stands");
    assert_eq!(
        d.count("SELECT count(*) FROM desk.discovery_candidate")
            .await,
        3
    );

    let mut t = tx::scoped(&d.api, d.tenant()).await.unwrap();
    let s = disc::latest_scan(&mut t, c).await.unwrap().unwrap();
    assert_eq!(s.scan_id, id);
    let expected = domain::digest::canonical_digest(&serde_json::json!({
        "policy": DiscoveryPolicy::default(),
        "candidates": cands,
    }));
    assert_eq!(s.digest, expected);
    assert_eq!(s.source_status["base"], "ok");
    let got: Vec<String> = disc::candidates(&mut t, id)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.symbol)
        .collect();
    assert_eq!(
        got,
        syms(&["AAPL", "NVDA", "MSFT"]),
        "eligible first, rank order"
    );
    assert_eq!(
        disc::scan_for(&mut t, c, day("2026-12-01"))
            .await
            .unwrap()
            .map(|s| s.scan_id),
        Some(id)
    );
    assert!(disc::scan_for(&mut t, c, day("2026-11-30"))
        .await
        .unwrap()
        .is_none());
    t.commit().await.unwrap();

    // Append-only, and the API never writes a scan.
    for sql in [
        "UPDATE desk.discovery_scan SET considered = 0",
        "DELETE FROM desk.discovery_scan",
        "UPDATE desk.discovery_candidate SET rank = 9",
        "DELETE FROM desk.discovery_candidate",
    ] {
        assert!(!attempt(&d.worker, d.tenant(), sql).await, "{sql}");
        assert!(!attempt(&d.api, d.tenant(), sql).await, "{sql}");
    }
    let mut t = tx::scoped(&d.api, d.tenant()).await.unwrap();
    assert!(disc::record_scan(&mut t, c, scan("2026-12-02", vec![]))
        .await
        .is_err());
}

// ---------- universe ----------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn paper_sync_adds_and_removes_only_discovery_rows(owner: PgPool) {
    let d = desk(owner).await;
    let c = d.paper();
    d.owner_list(c, &["AAPL", "MSFT"]).await;
    d.owner_list(c, &["AAPL"]).await; // MSFT: owner-disabled
    d.save(
        c,
        &DiscoveryPolicy {
            excludes: syms(&["TSLA"]),
            ..DiscoveryPolicy::default()
        },
    )
    .await
    .unwrap();

    let n = d
        .sync(c, &["AAPL", "MSFT", "NVDA", "TSLA", "SPY"])
        .await
        .unwrap();
    assert_eq!(n, 2);
    let rows = d.rows(c).await;
    let rows: Vec<_> = rows.iter().map(row).collect();
    assert_eq!(
        rows,
        [
            ("AAPL", "owner", true),
            ("MSFT", "owner", false), // never re-enabled by the worker
            ("NVDA", "discovery", true),
            ("SPY", "discovery", true),
        ]
    );

    // SPY leaves the list and is deleted; NVDA stays.
    assert_eq!(d.sync(c, &["NVDA"]).await.unwrap(), 1);
    let names: Vec<String> = d.rows(c).await.into_iter().map(|r| r.0).collect();
    assert_eq!(names, syms(&["AAPL", "MSFT", "NVDA"]));

    // The worker cannot change owner rows or add owner-origin rows directly.
    for sql in [
        "UPDATE desk.market_universe SET enabled = true",
        "DELETE FROM desk.market_universe WHERE origin = 'owner'",
    ] {
        let mut t = tx::scoped(&d.worker, d.tenant()).await.unwrap();
        let r = sqlx::query(sql).execute(&mut *t).await;
        assert!(r.is_err() || r.unwrap().rows_affected() == 0, "{sql}");
    }
    assert!(
        !attempt(
            &d.worker,
            d.tenant(),
            &format!(
                "INSERT INTO desk.market_universe (tenant_id, connection_id, symbol, origin)
                 VALUES ('{}', '{}', 'QQQ', 'owner')",
                d.tenant(),
                c.as_uuid()
            )
        )
        .await
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_held_discovery_symbol_is_kept(owner: PgPool) {
    let d = desk(owner).await;
    let c = d.paper();
    d.sync(c, &["NVDA", "SPY"]).await.unwrap();
    sqlx::query(
        "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
           mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
           desired_protective_qty, confirmed_protective_qty, state, opened_at)
         VALUES ($1, gen_random_uuid(), $2, 'paper', $3, gen_random_uuid(), 'SPY',
           'range-breakout@3', '{}', 5, 5, 0, 'open', now())",
    )
    .bind(d.tenant().as_uuid())
    .bind(d.t.ids.paper_account.as_uuid())
    .bind(d.t.ids.mandate.as_uuid())
    .execute(&d.owner)
    .await
    .unwrap();
    d.sync(c, &[]).await.unwrap();
    let names: Vec<String> = d.rows(c).await.into_iter().map(|r| r.0).collect();
    assert_eq!(names, syms(&["SPY"]));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_cap_leaves_owner_rows_first(owner: PgPool) {
    let d = desk(owner).await;
    let c = d.paper();
    let owned: Vec<String> = (0..98)
        .map(|i| {
            format!(
                "B{}{}",
                char::from(b'A' + (i / 26) as u8),
                char::from(b'A' + (i % 26) as u8)
            )
        })
        .collect();
    let mut t = tx::scoped(&d.api, d.tenant()).await.unwrap();
    md::set_universe(
        &mut t,
        c,
        &Universe::new(owned.iter().map(String::as_str)).unwrap(),
        None,
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
    assert_eq!(d.sync(c, &["NVDA", "SPY", "QQQ"]).await.unwrap(), 2);
    let enabled = d
        .count("SELECT count(*) FROM desk.market_universe WHERE enabled")
        .await;
    assert_eq!(enabled, 100);
    let mut t = tx::scoped(&d.worker, d.tenant()).await.unwrap();
    assert!(md::universe(&mut t, c).await.is_ok());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_next_sync_trims_discovery_rows_the_owner_crowded_out(owner: PgPool) {
    let d = desk(owner).await;
    let c = d.paper();
    d.sync(c, &["NVDA", "SPY", "QQQ"]).await.unwrap();
    // The owner then lists 99 symbols: 102 enabled rows until the worker's next sync.
    let owned: Vec<String> = (0..99)
        .map(|i| {
            format!(
                "C{}{}",
                char::from(b'A' + (i / 26) as u8),
                char::from(b'A' + (i % 26) as u8)
            )
        })
        .collect();
    d.owner_list(c, &owned.iter().map(String::as_str).collect::<Vec<_>>())
        .await;
    // Over the cap until the next sync, the read still answers: owner rows first, then
    // discovery rows by symbol, cut at 100 (C1: ingest and Market runs never stop).
    let mut t = tx::scoped(&d.worker, d.tenant()).await.unwrap();
    let read = md::universe(&mut t, c).await.unwrap().symbols();
    assert_eq!(read.len(), 100);
    assert!(read.contains(&"NVDA".to_string()));
    assert!(!read.contains(&"QQQ".to_string()) && !read.contains(&"SPY".to_string()));
    assert_eq!(md::pinned(&mut t, c).await.unwrap(), owned);
    drop(t);
    assert_eq!(d.sync(c, &["NVDA", "SPY", "QQQ"]).await.unwrap(), 2);
    let names: Vec<String> = d
        .rows(c)
        .await
        .into_iter()
        .filter(|r| r.1 == "discovery")
        .map(|r| r.0)
        .collect();
    assert_eq!(names, syms(&["NVDA"]), "watch order decides who stays");
    let mut t = tx::scoped(&d.worker, d.tenant()).await.unwrap();
    assert_eq!(md::universe(&mut t, c).await.unwrap().symbols().len(), 100);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_owner_save_counts_held_discovery_rows_against_the_cap(owner: PgPool) {
    let d = desk(owner).await;
    let c = d.paper();
    d.sync(c, &["NVDA", "SPY"]).await.unwrap();
    sqlx::query(
        "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
           mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
           desired_protective_qty, confirmed_protective_qty, state, opened_at)
         VALUES ($1, gen_random_uuid(), $2, 'paper', $3, gen_random_uuid(), 'SPY',
           'range-breakout@3', '{}', 5, 5, 0, 'open', now())",
    )
    .bind(d.tenant().as_uuid())
    .bind(d.t.ids.paper_account.as_uuid())
    .bind(d.t.ids.mandate.as_uuid())
    .execute(&d.owner)
    .await
    .unwrap();
    let owned: Vec<String> = (0..100)
        .map(|i| {
            format!(
                "D{}{}",
                char::from(b'A' + (i / 26) as u8),
                char::from(b'A' + (i % 26) as u8)
            )
        })
        .collect();
    // 100 owner symbols plus the held SPY is 101: refused (NVDA is not held, so not counted).
    let mut t = tx::scoped(&d.api, d.tenant()).await.unwrap();
    let e = md::set_universe(
        &mut t,
        c,
        &Universe::new(owned.iter().map(String::as_str)).unwrap(),
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(code(e), ErrorCode::Validation);
    drop(t);
    // Listing SPY itself takes the row over, so it is not counted twice.
    let mut with_spy = owned[..99].to_vec();
    with_spy.push("SPY".into());
    d.owner_list(c, &with_spy.iter().map(String::as_str).collect::<Vec<_>>())
        .await;
    let mut t = tx::scoped(&d.api, d.tenant()).await.unwrap();
    assert_eq!(md::pinned(&mut t, c).await.unwrap().len(), 100);
    assert_eq!(md::universe(&mut t, c).await.unwrap().symbols().len(), 100);
}

/// An open position on `symbol` in the paper account (as the superuser).
async fn hold(d: &Desk, symbol: &str) {
    sqlx::query(
        "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
           mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
           desired_protective_qty, confirmed_protective_qty, state, opened_at)
         VALUES ($1, gen_random_uuid(), $2, 'paper', $3, gen_random_uuid(), $4,
           'range-breakout@3', '{}', 5, 5, 0, 'open', now())",
    )
    .bind(d.tenant().as_uuid())
    .bind(d.t.ids.paper_account.as_uuid())
    .bind(d.t.ids.mandate.as_uuid())
    .bind(symbol)
    .execute(&d.owner)
    .await
    .unwrap();
}

/// rd_fix M1: over the cap, a held crew row is read before an unheld one even when it sorts last.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn over_the_cap_a_held_crew_row_is_read_before_unheld_ones(owner: PgPool) {
    let d = desk(owner).await;
    let c = d.paper();
    d.sync(c, &["NVDA", "SPY", "ZZZZ"]).await.unwrap();
    hold(&d, "ZZZZ").await;
    // 99 owner symbols plus the held ZZZZ is 100: allowed; NVDA and SPY are not held.
    let owned: Vec<String> = (0..99)
        .map(|i| {
            format!(
                "E{}{}",
                char::from(b'A' + (i / 26) as u8),
                char::from(b'A' + (i % 26) as u8)
            )
        })
        .collect();
    d.owner_list(c, &owned.iter().map(String::as_str).collect::<Vec<_>>())
        .await;
    for pool in [&d.api, &d.worker] {
        let mut t = tx::scoped(pool, d.tenant()).await.unwrap();
        let read = md::universe(&mut t, c).await.unwrap().symbols();
        assert_eq!(read.len(), 100);
        assert!(read.contains(&"ZZZZ".to_string()), "the held row stays");
        assert!(!read.contains(&"NVDA".to_string()));
    }
}

/// rd_fix m1: the DELETE itself skips a held row, so a position opened after the sync read its
/// held set (a concurrent T1) cannot lose its universe row.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_discovery_delete_never_removes_a_held_row(owner: PgPool) {
    let d = desk(owner).await;
    let c = d.paper();
    d.sync(c, &["NVDA", "SPY"]).await.unwrap();
    hold(&d, "SPY").await;
    let mut t = tx::scoped(&d.worker, d.tenant()).await.unwrap();
    let n = disc::delete_unheld_discovery_rows(&mut t, c, &syms(&["NVDA", "SPY"]))
        .await
        .unwrap();
    t.commit().await.unwrap();
    assert_eq!(n, 1);
    let names: Vec<String> = d.rows(c).await.into_iter().map(|r| r.0).collect();
    assert_eq!(names, syms(&["SPY"]));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_owner_listing_takes_over_a_discovery_row(owner: PgPool) {
    let d = desk(owner).await;
    let c = d.paper();
    d.owner_list(c, &["AAPL"]).await;
    d.sync(c, &["NVDA", "SPY"]).await.unwrap();
    // The owner PUT neither disables nor deletes discovery rows it does not name.
    d.owner_list(c, &["AAPL", "NVDA"]).await;
    let rows = d.rows(c).await;
    let rows: Vec<_> = rows.iter().map(row).collect();
    assert_eq!(
        rows,
        [
            ("AAPL", "owner", true),
            ("NVDA", "owner", true),
            ("SPY", "discovery", true),
        ]
    );
    // NVDA is the owner's now: leaving the shortlist does not remove it.
    d.sync(c, &[]).await.unwrap();
    let names: Vec<String> = d.rows(c).await.into_iter().map(|r| r.0).collect();
    assert_eq!(names, syms(&["AAPL", "NVDA"]));
}

// ---------- live (D2) ----------

const VERSION: &str = "range-breakout@3";

/// Live tests run in 2036 so the live authority (expiring at the session close after `now`) is
/// never behind the database's wall clock, as `tests/market_live.rs` does.
fn live_now() -> DateTime<Utc> {
    "2036-12-01T15:00:00Z".parse().unwrap()
}

async fn manifest_digest(d: &Desk) -> String {
    sqlx::query_scalar(
        "SELECT content_digest FROM desk.strategy_version WHERE strategy_version_id = $1",
    )
    .bind(VERSION)
    .fetch_one(&d.owner)
    .await
    .unwrap()
}

/// A person of the tenant approves `VERSION` for live entries (0018).
async fn approve_strategy(d: &Desk) {
    let digest = manifest_digest(d).await;
    storage::strategy_approval::approve(
        &d.api,
        d.tenant(),
        d.t.ids.user,
        VERSION,
        storage::strategy_approval::ApproveStrategyInput {
            confirm: storage::strategy_approval::approve_phrase(VERSION),
            content_digest: digest,
            note: None,
        },
        Some("approve-strategy".into()),
        live_now(),
    )
    .await
    .unwrap();
}

/// A calibration of `symbol` for `VERSION` (recorded on the paper connection), valid for a week
/// after `live_now`; approved for live by a person when `approve`, else a draft.
async fn calibration_of(d: &Desk, symbol: &str, approve: bool) {
    let digest = manifest_digest(d).await;
    let to = day("2036-11-30");
    let body = CalibrationBody {
        symbol: symbol.into(),
        strategy_version_id: VERSION.into(),
        manifest_digest: digest,
        method_version: calibration::types::METHOD_VERSION.into(),
        params: MethodParams::default(),
        cost_model: CostModel {
            half_spread_bp: dec!(3),
            slippage_bp: dec!(1),
            stop_slippage_bp: dec!(2),
            fee_per_execution: dec!(0),
            half_spread_source: "floor".into(),
            half_spread_samples: 0,
            half_spread_sessions: 0,
            half_spread_percentile: rust_decimal::Decimal::ZERO,
        },
        seed: 42,
        feed: "iex".into(),
        universe_size: 3,
        data_from: to - chrono::Duration::days(120),
        data_to: to,
        selection_from: to - chrono::Duration::days(120),
        selection_to: to - chrono::Duration::days(90),
        evaluation_from: to - chrono::Duration::days(89),
        evaluation_to: to,
        data_digest: "sha256:aa".into(),
        family_size: 10,
        signals: 120,
        unfilled: 4,
        selection_trades: 20,
        sample_size: 84,
        trade_sessions: 31,
        ev_net: Some(dec!(4.50)),
        lower_bound: Some(dec!(1.20)),
        es95: Some(dec!(18.00)),
        stdev: Some(dec!(9.00)),
        stress_ratio: Some(dec!(2.5)),
        model_support: true,
        support_reasons: vec![],
        capacity_ok: true,
        lambda: dec!(0.10),
        reserved_capital: dec!(2000.00),
        valid_until: "2036-12-07T21:00:00Z".parse().unwrap(),
    };
    let mut t = tx::scoped(&d.worker, d.tenant()).await.unwrap();
    let (id, _) = storage::calibration::insert(&mut t, d.paper(), &body)
        .await
        .unwrap();
    t.commit().await.unwrap();
    if !approve {
        return;
    }
    let view = storage::calibration::get(&d.api, d.tenant(), id, live_now())
        .await
        .unwrap();
    storage::calibration::approve(
        &d.api,
        d.tenant(),
        d.t.ids.user,
        id,
        storage::calibration::ApproveCalibrationInput {
            confirm: format!("{}{}", storage::calibration::APPROVE_PREFIX, view.row.label),
            digest: view.row.digest.clone(),
            note: None,
        },
        0,
        live_now(),
    )
    .await
    .unwrap();
}

/// The five live-access steps and GO LIVE (as `tests/market_live.rs`); returns the live Alpaca
/// connection the first step created.
async fn unlock_live(d: &Desk) -> ConnectionId {
    use domain::live::{ExpiryChoice, LiveAuthority, LiveLimits};
    use storage::live_access::{self, BrokerInput, BrokerReading, LiveBroker};
    let (tenant, user) = (d.tenant(), d.t.ids.user);
    live_access::save_broker(
        &d.api,
        tenant,
        user,
        BrokerInput {
            broker: LiveBroker::Alpaca,
            alias: "Main".into(),
            credential_ref: "vault:live-key".into(),
        },
        true,
        live_now(),
    )
    .await
    .unwrap();
    let (account, mandate) = (d.t.ids.paper_account, d.t.ids.mandate);
    sqlx::raw_sql(&format!(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
           mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
           idempotency_key, request_hash, created_at)
         VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 'R-3001', '{account}',
           'paper', '{mandate}', 1, 'full_team', 'earnings-session', 'test', 'Closed', '[]',
           'proof-run', 'h', now());
         INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, trade_id, status, body,
           journal_watermark, usage_watermark)
         VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 1, gen_random_uuid(),
           'final', '{{\"net_contribution\":\"26.40\",\"open_quantity\":0,
                      \"reconciled_at\":\"2026-11-20T16:00:00Z\"}}', 'j', 'u');"
    ))
    .execute(&d.owner)
    .await
    .unwrap();
    live_access::save_limits(
        &d.api,
        tenant,
        user,
        LiveLimits {
            capital: dec!(2050),
            planned_loss: dec!(25),
            stress_limit: dec!(55),
            daily_loss: dec!(100),
        },
        true,
        live_now(),
    )
    .await
    .unwrap();
    live_access::save_authority(
        &d.api,
        tenant,
        user,
        LiveAuthority::Review,
        ExpiryChoice::Session,
        true,
        live_now(),
    )
    .await
    .unwrap();
    live_access::unlock(
        &d.api,
        tenant,
        user,
        "GO LIVE",
        BrokerReading {
            broker_account_ref: "LIVE-1".into(),
            cash: dec!(5000),
            positions: Vec::new(),
        },
        true,
        live_now(),
    )
    .await
    .unwrap();
    let c: Uuid = sqlx::query_scalar(
        "SELECT connection_id FROM desk.broker_connection
          WHERE account_id = $1 AND broker = 'alpaca' AND environment = 'live'",
    )
    .bind(d.t.ids.live_account.as_uuid())
    .fetch_one(&d.owner)
    .await
    .unwrap();
    ConnectionId::from_uuid(c)
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_sync_writes_nothing_without_unlocked_access(owner: PgPool) {
    let d = desk(owner).await;
    let live = d.live_connection().await;
    // Approved strategy and calibrations, but no live access on this connection.
    approve_strategy(&d).await;
    calibration_of(&d, "NVDA", true).await;
    assert_eq!(
        d.sync_at(live, &["NVDA", "SPY"], live_now()).await.unwrap(),
        0
    );
    assert!(d.rows(live).await.is_empty());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_sync_adds_only_approved_symbols_and_drops_them_when_approval_lapses(owner: PgPool) {
    let d = desk(owner).await;
    let live = unlock_live(&d).await;
    d.owner_list(live, &["AAPL", "MSFT"]).await;
    d.owner_list(live, &["MSFT"]).await; // AAPL: owner-disabled on live
    calibration_of(&d, "AAPL", true).await;
    calibration_of(&d, "NVDA", true).await;
    calibration_of(&d, "QQQ", true).await;
    calibration_of(&d, "SPY", false).await; // a draft is paper-only
                                            // Calibrations alone are not enough: the strategy version must pass the live gate too.
    assert_eq!(d.sync_at(live, &["QQQ"], live_now()).await.unwrap(), 0);
    approve_strategy(&d).await;
    let mut t = tx::scoped(&d.api, d.tenant()).await.unwrap();
    disc::save_policy(
        &mut t,
        d.tenant(),
        live,
        &DiscoveryPolicy {
            excludes: syms(&["NVDA"]),
            ..DiscoveryPolicy::default()
        },
        d.t.ids.user,
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
    // NVDA approved but excluded; AAPL approved but owner-disabled; SPY only a draft.
    let watch = ["AAPL", "NVDA", "SPY", "QQQ"];
    assert_eq!(d.sync_at(live, &watch, live_now()).await.unwrap(), 1);
    let rows = d.rows(live).await;
    let rows: Vec<_> = rows.iter().map(row).collect();
    assert_eq!(
        rows,
        [
            ("AAPL", "owner", false),
            ("MSFT", "owner", true),
            ("QQQ", "discovery", true),
        ]
    );
    // rd_fix m2: with the worker's operator flag off, nothing joins the live universe (AAPL
    // and NVDA stay out whatever), and removals still happen: QQQ leaves the watch, so it goes.
    let flag_off = |watch: Vec<String>| {
        let (pool, tenant) = (d.worker.clone(), d.tenant());
        async move {
            let mut t = tx::scoped(&pool, tenant).await.unwrap();
            let n = disc::sync_discovery_universe_for(&mut t, live, &watch, live_now(), false)
                .await
                .unwrap();
            t.commit().await.unwrap();
            n
        }
    };
    assert_eq!(flag_off(syms(&[])).await, 1);
    assert_eq!(
        flag_off(syms(&watch)).await,
        0,
        "no live add with the flag off"
    );
    assert!(d.rows(live).await.iter().all(|r| r.1 == "owner"));
    assert_eq!(d.sync_at(live, &watch, live_now()).await.unwrap(), 1);
    // An existing, still approved row stays with the flag off.
    assert_eq!(flag_off(syms(&watch)).await, 0);
    assert!(d.rows(live).await.iter().any(|r| r.0 == "QQQ"));
    // Still on the watch, but the approval has expired: the row goes.
    let later: DateTime<Utc> = "2036-12-08T15:00:00Z".parse().unwrap();
    assert_eq!(d.sync_at(live, &watch, later).await.unwrap(), 1);
    let names: Vec<String> = d.rows(live).await.into_iter().map(|r| r.0).collect();
    assert_eq!(names, syms(&["AAPL", "MSFT"]));
}
// ---------- mandate symbols, follow, proposals ----------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn mandate_symbols_follow_the_newest_unexpired_shortlist_minus_excludes(owner: PgPool) {
    let d = desk(owner).await;
    let c = d.paper();
    let m = d.t.ids.mandate;
    let tenant = d.tenant();
    let read = |pool: PgPool| async move {
        let mut t = tx::scoped(&pool, tenant).await.unwrap();
        disc::mandate_symbols(&mut t, m, now()).await.unwrap()
    };
    let base = syms(&["KITE", "MRDN", "ORLN", "VLTA"]);
    assert_eq!(read(d.worker.clone()).await, base);

    d.record(
        c,
        "2026-11-30",
        vec![cand("OLD", 1, true, Some("2026-12-09T21:00:00Z"))],
    )
    .await;
    d.record(
        c,
        "2026-12-01",
        vec![
            cand("NVDA", 1, true, Some("2026-12-02T21:00:00Z")),
            cand("GONE", 2, true, Some("2026-12-01T14:00:00Z")),
            cand("SKIP", 3, false, Some("2026-12-02T21:00:00Z")),
            cand("KITE", 4, true, Some("2026-12-02T21:00:00Z")),
        ],
    )
    .await;
    assert_eq!(read(d.worker.clone()).await, base, "not following yet");

    let mut t = tx::scoped(&d.api, d.tenant()).await.unwrap();
    assert!(!disc::follows(&mut t, m).await.unwrap());
    disc::set_follow(&mut t, d.tenant(), m, true, d.t.ids.user)
        .await
        .unwrap();
    assert!(disc::follows(&mut t, m).await.unwrap());
    let dto = storage::mandates::get(&mut t, m).await.unwrap();
    assert!(dto.follow_discovery);
    t.commit().await.unwrap();
    assert_eq!(
        read(d.worker.clone()).await,
        syms(&["KITE", "MRDN", "NVDA", "ORLN", "VLTA"])
    );

    d.save(
        c,
        &DiscoveryPolicy {
            excludes: syms(&["NVDA", "KITE"]),
            ..DiscoveryPolicy::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(read(d.api.clone()).await, syms(&["MRDN", "ORLN", "VLTA"]));
}

/// A skipped candidate that was calibrated (a stored calibration, it showed no edge).
async fn tested(d: &Desk, symbol: &str, rank: i32, valid_until: &str) -> CandidateRow {
    calibration_of(d, symbol, false).await;
    let id: Uuid =
        sqlx::query_scalar("SELECT calibration_id FROM desk.calibration WHERE symbol = $1")
            .bind(symbol)
            .fetch_one(&d.owner)
            .await
            .unwrap();
    CandidateRow {
        reason_code: Some("selection_failed".into()),
        calibration_id: Some(id),
        ..cand(symbol, rank, false, Some(valid_until))
    }
}

// 2026-12-04 exploration shakedown: the lane trades when nothing shows an edge, so a following
// mandate in the lane also watches the shortlist's calibrated, unexpired, no-edge candidates.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_exploration_mandate_also_watches_the_shortlists_tested_pairs(owner: PgPool) {
    let d = desk(owner).await;
    let c = d.paper();
    let m = d.t.ids.mandate;
    let tenant = d.tenant();
    let read = |pool: PgPool| async move {
        let mut t = tx::scoped(&pool, tenant).await.unwrap();
        disc::mandate_symbols(&mut t, m, now()).await.unwrap()
    };
    let base = syms(&["KITE", "MRDN", "ORLN", "VLTA"]);
    d.record(
        c,
        "2026-12-01",
        vec![
            cand("NVDA", 1, true, Some("2026-12-02T21:00:00Z")),
            tested(&d, "SPY", 2, "2026-12-02T21:00:00Z").await,
            tested(&d, "IWM", 3, "2026-12-02T21:00:00Z").await,
            tested(&d, "OLDT", 4, "2026-12-01T14:00:00Z").await,
            cand("WIDE", 5, false, Some("2026-12-02T21:00:00Z")),
        ],
    )
    .await;
    let mut t = tx::scoped(&d.api, tenant).await.unwrap();
    disc::set_follow(&mut t, tenant, m, true, d.t.ids.user)
        .await
        .unwrap();
    t.commit().await.unwrap();
    let following = syms(&["KITE", "MRDN", "NVDA", "ORLN", "VLTA"]);
    assert_eq!(
        read(d.worker.clone()).await,
        following,
        "lane off: edge only"
    );

    sqlx::query("UPDATE desk.mandate SET exploration = true WHERE mandate_id = $1")
        .bind(m.as_uuid())
        .execute(&d.owner)
        .await
        .unwrap();
    assert_eq!(
        read(d.worker.clone()).await,
        syms(&["IWM", "KITE", "MRDN", "NVDA", "ORLN", "SPY", "VLTA"]),
        "lane on: plus calibrated, unexpired, no-edge; never uncalibrated or expired"
    );

    d.save(
        c,
        &DiscoveryPolicy {
            excludes: syms(&["SPY"]),
            ..DiscoveryPolicy::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        read(d.api.clone()).await,
        syms(&["IWM", "KITE", "MRDN", "NVDA", "ORLN", "VLTA"]),
        "excludes still win"
    );

    let mut t = tx::scoped(&d.api, tenant).await.unwrap();
    disc::set_follow(&mut t, tenant, m, false, d.t.ids.user)
        .await
        .unwrap();
    t.commit().await.unwrap();
    assert_eq!(
        read(d.worker.clone()).await,
        base,
        "not following: allow-list only"
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn proposals_are_capped_at_ten_a_day(owner: PgPool) {
    let d = desk(owner).await;
    let c = d.paper();
    let date = day("2026-12-01");
    let first: Vec<String> = (0..7)
        .map(|i| format!("P{}", char::from(b'A' + i)))
        .collect();
    let mut t = tx::scoped(&d.api, d.tenant()).await.unwrap();
    assert_eq!(
        disc::record_proposals(&mut t, c, date, &first, "news")
            .await
            .unwrap(),
        7
    );
    let more: Vec<String> = (0..8)
        .map(|i| format!("P{}", char::from(b'D' + i)))
        .collect();
    // PD..PG are duplicates; PH..PK are four new ones: 11 is over the cap, refused whole (422).
    let over = disc::record_proposals(&mut t, c, date, &more, "sector")
        .await
        .unwrap_err();
    assert!(
        matches!(&over, StorageError::Api(e) if e.code == ErrorCode::Validation),
        "{over:?}"
    );
    assert_eq!(disc::proposals(&mut t, c, date).await.unwrap().len(), 7);
    // Three new ones (and the duplicates) fit exactly.
    assert_eq!(
        disc::record_proposals(&mut t, c, date, &more[..7], "sector")
            .await
            .unwrap(),
        3
    );
    assert_eq!(disc::proposals(&mut t, c, date).await.unwrap().len(), 10);
    assert!(
        disc::record_proposals(&mut t, c, date, &syms(&["ok"]), "news")
            .await
            .is_err()
    );
    t.commit().await.unwrap();
    let mut t = tx::scoped(&d.api, d.tenant()).await.unwrap();
    assert!(
        disc::record_proposals(&mut t, c, date, &syms(&["QQQ"]), "rumour")
            .await
            .is_err()
    );
}

// ---------- tenancy and roles ----------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn another_tenant_sees_nothing_and_roles_are_minimal(owner: PgPool) {
    let d = desk(owner).await;
    let other = second_tenant(&d.owner).await;
    let c = d.paper();
    d.save(
        c,
        &DiscoveryPolicy {
            max_watch: 7,
            ..DiscoveryPolicy::default()
        },
    )
    .await
    .unwrap();
    d.record(c, "2026-12-01", vec![cand("NVDA", 1, true, None)])
        .await;

    for pool in [&d.api, &d.worker] {
        let mut t = tx::scoped(pool, other.ids.tenant).await.unwrap();
        for table in ["discovery_policy", "discovery_scan", "discovery_candidate"] {
            let n: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM desk.{table}"))
                .fetch_one(&mut *t)
                .await
                .unwrap();
            assert_eq!(n, 0, "{table}");
        }
        // Another tenant's connection is not found (fails closed), never a default policy.
        assert!(matches!(
            disc::policy(&mut t, c).await,
            Err(StorageError::NotFound(_))
        ));
        assert!(disc::latest_scan(&mut t, c).await.unwrap().is_none());
    }

    let tenant = d.tenant();
    let m = d.t.ids.mandate.as_uuid();
    assert!(
        !attempt(
            &d.worker,
            tenant,
            &format!(
                "INSERT INTO desk.discovery_policy (tenant_id, connection_id, policy)
                 VALUES ('{tenant}', '{}', '{{}}')",
                c.as_uuid()
            )
        )
        .await
    );
    assert!(
        !attempt(
            &d.worker,
            tenant,
            "UPDATE desk.discovery_policy SET revision = 9"
        )
        .await
    );
    assert!(
        !attempt(
            &d.worker,
            tenant,
            &format!(
                "INSERT INTO desk.mandate_discovery (tenant_id, mandate_id) VALUES ('{tenant}', '{m}')"
            )
        )
        .await
    );
    assert!(
        !attempt(
            &d.api,
            tenant,
            &format!(
                "INSERT INTO desk.discovery_scan (tenant_id, connection_id, session_date,
                   policy_revision, policy, source_status, considered, passed_filter, calibrated,
                   with_edge, digest, finished_at)
                 VALUES ('{tenant}', '{}', '2026-12-05', 0, '{{}}', '{{}}', 0, 0, 0, 0,
                   'sha256:x', now())",
                c.as_uuid()
            )
        )
        .await
    );
}

/// Coordinator M2/M3: on the LIVE book the desk status watches only symbols in the live universe
/// with a person-approved usable calibration under an unlocked access; otherwise NO_EDGE says
/// LIVE_LOCKED or NEEDS_APPROVAL. A review-only access never claims autonomy (LIVE_REVIEW).
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_live_desk_status_watches_only_approved_symbols_under_unlocked_access(owner: PgPool) {
    use storage::desk_status::{self as ds, Stage};
    let d = desk(owner).await;
    let live = unlock_live(&d).await;
    approve_strategy(&d).await;
    calibration_of(&d, "NVDA", true).await;
    calibration_of(&d, "SPY", false).await; // a draft: paper only
    let (tenant, live_account) = (d.tenant(), d.t.ids.live_account);
    // A live mandate that follows the crew's shortlist: a copy of the seed mandate on the live
    // account (as the superuser).
    let mandate = Uuid::new_v4();
    sqlx::raw_sql(&format!(
        "INSERT INTO desk.mandate SELECT (jsonb_populate_record(NULL::desk.mandate,
             to_jsonb(m) || jsonb_build_object('mandate_id', '{mandate}',
                                               'account_id', '{live_account}',
                                               'environment', 'live'))).*
           FROM desk.mandate m WHERE m.mandate_id = '{seed}';
         INSERT INTO desk.mandate_version SELECT (jsonb_populate_record(NULL::desk.mandate_version,
             to_jsonb(v) || jsonb_build_object('mandate_id', '{mandate}'))).*
           FROM desk.mandate_version v WHERE v.mandate_id = '{seed}';
         INSERT INTO desk.mandate_discovery (tenant_id, mandate_id, follow_discovery)
           VALUES ('{tenant}', '{mandate}', true);",
        seed = d.t.ids.mandate,
    ))
    .execute(&d.owner)
    .await
    .unwrap();
    // Today's session, fresh prices, an alive worker with live trading on, today's scan.
    let today = day("2036-12-01");
    let mut t = tx::scoped(&d.worker, tenant).await.unwrap();
    md::record_sessions(
        &mut t,
        live,
        &[market::session::TradingSession {
            date: today,
            open_at: "2036-12-01T14:30:00Z".parse().unwrap(),
            close_at: "2036-12-01T21:00:00Z".parse().unwrap(),
        }],
        live_now(),
    )
    .await
    .unwrap();
    for kind in [md::FeedKind::Quotes, md::FeedKind::Bars] {
        md::record_feed_attempt(&mut t, live, kind, live_now(), None)
            .await
            .unwrap();
    }
    disc::record_modes(&mut t, live, "paper+live", "enabled", live_now())
        .await
        .unwrap();
    let eligible = |s: &str, rank| CandidateRow {
        strategy_version_id: Some(VERSION.into()),
        ..cand(s, rank, true, Some("2036-12-07T21:00:00Z"))
    };
    disc::record_scan(
        &mut t,
        live,
        NewScan {
            finished_at: live_now(),
            ..scan("2036-12-01", vec![eligible("NVDA", 1), eligible("SPY", 2)])
        },
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
    d.sync_at(live, &["NVDA", "SPY"], live_now()).await.unwrap();
    let read = || {
        let api = d.api.clone();
        async move {
            let mut t = tx::scoped_snapshot(&api, tenant).await.unwrap();
            let s = ds::read(
                &mut t,
                live_account,
                domain::enums::Environment::Live,
                live_now(),
                true,
            )
            .await
            .unwrap();
            t.commit().await.unwrap();
            s
        }
    };
    let s = read().await;
    let watched: Vec<_> = s.watching.iter().map(|w| w.symbol.as_str()).collect();
    assert_eq!(watched, ["NVDA"], "SPY has only a draft calibration");
    assert_eq!(
        (s.stage, s.stage_reason.as_deref()),
        (Stage::Watching, Some("LIVE_REVIEW")),
        "a review-only live access never reads as autonomous"
    );
    // The live mandate is automatic, but the live access is review: the pill says review.
    sqlx::query("UPDATE desk.mandate_version SET authority = 'auto_paper' WHERE mandate_id = $1")
        .bind(mandate)
        .execute(&d.owner)
        .await
        .unwrap();
    assert_eq!(read().await.autonomy.authority.as_deref(), Some("review"));
    // NVDA's approval is revoked: nothing approved is left.
    sqlx::query(
        "UPDATE desk.calibration SET valid_until = '2036-12-01T00:00:00Z' WHERE symbol = 'NVDA'",
    )
    .execute(&d.owner)
    .await
    .unwrap();
    let s = read().await;
    assert!(s.watching.is_empty());
    assert_eq!(
        (s.stage, s.stage_reason.as_deref()),
        (Stage::NoEdge, Some("NEEDS_APPROVAL"))
    );
    // The live access is revoked: locked.
    sqlx::query(
        "UPDATE desk.live_access SET revoked_at = '2036-12-01T15:00:00Z', revoked_by = unlocked_by",
    )
    .execute(&d.owner)
    .await
    .unwrap();
    let s = read().await;
    assert!(s.watching.is_empty());
    assert_eq!(
        (s.stage, s.stage_reason.as_deref()),
        (Stage::NoEdge, Some("LIVE_LOCKED"))
    );
}

/// rd_fix2 (design 6.1 `pairs`): a symbol's calibrated pairs are the newest shown calibration
/// per version, scored with the rank's formula; another symbol's calibrations are not listed.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn symbol_pairs_lists_the_symbols_calibrations_per_version(owner: PgPool) {
    let d = desk(owner).await;
    calibration_of(&d, "NVDA", false).await;
    calibration_of(&d, "SPY", false).await;
    let mut t = tx::scoped(&d.api, d.tenant()).await.unwrap();
    let pairs = disc::symbol_pairs(&mut t, "NVDA", None, live_now())
        .await
        .unwrap();
    assert_eq!(pairs.len(), 1);
    assert_eq!(
        (
            pairs[0].symbol.as_str(),
            pairs[0].strategy_version_id.as_str()
        ),
        ("NVDA", VERSION)
    );
    // (1.20 - 0.10 * 18.00) / 2000.00 * 10000
    assert_eq!(pairs[0].score_bp(), Some(dec!(-3.00)));
    assert!(disc::symbol_pairs(&mut t, "MSFT", None, live_now())
        .await
        .unwrap()
        .is_empty());
}
