//! Real desk 3.2: the real workspace bootstrap, the server-side refusal of fixture runs, the
//! summary's venue-calendar session and the unchanged demo seed. Handlers run as `desk_api`.
use chrono::{DateTime, Utc};
use domain::enums::{FixtureId, PaceMode, RunVariant};
use domain::error::ErrorCode;
use domain::policy::MandatePolicy;
use market::session::TradingSession;
use serde_json::json;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::discovery::WorkspaceKind;
use storage::market_runs::{start_market_run, StartMarketRunInput};
use storage::research::{start_run, StartRunInput};
use storage::scoring::NoCalibration;
use storage::summary::MarketSession;
use storage::{reference, seed, tx, StorageError};

const REFUSAL: &str =
    "This workspace trades real market data only. Recorded sessions are not available.";

fn repo(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name)
}

async fn real(owner: &PgPool) -> seed::SeedIds {
    reference::load_strategies(owner, &repo("strategies"))
        .await
        .unwrap();
    seed::bootstrap_real(owner, &repo("fixtures"), &repo("strategies"))
        .await
        .unwrap()
}

/// Row counts of every table the seed writes, plus the fixture facts.
async fn counts(owner: &PgPool) -> Vec<i64> {
    let tables = [
        "tenant",
        "app_user",
        "membership",
        "account",
        "workspace_preferences",
        "run_display_seq",
        "mandate",
        "mandate_version",
        "mandate_allocation",
        "mandate_discovery",
        "model_provider",
        "prompt_version",
        "model_profile_version",
        "broker_connection",
        "workflow_run",
        "evidence_item",
        "mark",
    ];
    let mut out = Vec::new();
    for t in tables {
        out.push(
            sqlx::query_scalar(&format!("SELECT count(*) FROM desk.{t}"))
                .fetch_one(owner)
                .await
                .unwrap(),
        );
    }
    out
}

fn fixture_input(ids: &seed::SeedIds) -> StartRunInput {
    StartRunInput {
        mandate_id: ids.mandate,
        fixture: FixtureId::EarningsSession,
        variant: RunVariant::FullTeam,
        pace_mode: PaceMode::Instant,
        trigger: "manual".into(),
        seed: 42,
        idempotency_key: "real-refusal".into(),
        request_hash: "h".into(),
        evaluation: None,
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn real_bootstrap_writes_no_fixture_facts_and_is_idempotent(owner: PgPool) {
    let ids = real(&owner).await;
    let before = counts(&owner).await;
    // workflow_run, evidence_item, mark
    assert_eq!(&before[14..], &[0, 0, 0]);
    let (kind, next): (String, i64) = sqlx::query_as(
        "SELECT t.workspace_kind, s.next_number FROM desk.tenant t JOIN desk.run_display_seq s USING (tenant_id)",
    )
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!((kind.as_str(), next), ("real", 1));

    let (name, authority, versions, policy): (String, String, Vec<String>, serde_json::Value) =
        sqlx::query_as(
            "SELECT name, authority::text, strategy_version_ids, policy FROM desk.mandate_version
              WHERE mandate_id = $1",
        )
        .bind(ids.mandate.as_uuid())
        .fetch_one(&owner)
        .await
        .unwrap();
    assert_eq!(
        (name.as_str(), authority.as_str()),
        ("Crew shortlist", "review")
    );
    let market: Vec<String> =
        strategy::load_manifests_for(&repo("strategies"), domain::live::RunSource::Market)
            .unwrap()
            .into_iter()
            .map(|m| m.strategy_version_id)
            .collect();
    assert!(!market.is_empty());
    let mut sorted = versions.clone();
    sorted.sort();
    assert_eq!(sorted, market);
    assert!(!versions.contains(&"event-continuation@5".to_string()));
    assert_eq!(policy["allowed_symbols"], json!([]));
    assert_eq!(versions[0], "event-continuation@6");
    let follows: bool = sqlx::query_scalar(
        "SELECT follow_discovery FROM desk.mandate_discovery WHERE mandate_id = $1",
    )
    .bind(ids.mandate.as_uuid())
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(follows);
    // C3: the mandate read names the Market version's strategy, not an empty label.
    let api = storage::testkit::role_pool(&owner, "desk_api").await;
    let mut t = tx::scoped(&api, ids.tenant).await.unwrap();
    let m = storage::mandates::get(&mut t, ids.mandate).await.unwrap();
    assert_eq!(m.strategy, "Event continuation");
    // An unchanged Save keeps every pinned Market version (never a fixture id, never one of them).
    let input: storage::mandates::MandateInput = serde_json::from_value(json!({
        "name": m.name, "capital": m.capital, "planned_loss": m.planned_loss,
        "stress_limit": m.stress_limit, "daily_loss": m.daily_loss,
        "daily_model_budget": m.daily_model_budget, "strategy": m.strategy, "authority": "review",
    }))
    .unwrap();
    let saved = storage::mandates::patch(
        &mut t,
        ids.tenant,
        ids.user,
        ids.mandate,
        Some(m.revision),
        &input,
    )
    .await
    .unwrap();
    assert_eq!(saved.strategy_version_ids, versions);
    drop(t);

    // Second call (and a demo seed on the same database) write nothing.
    assert_eq!(real(&owner).await.tenant, ids.tenant);
    seed::seed_workspace(&owner, &repo("fixtures"))
        .await
        .unwrap();
    assert_eq!(counts(&owner).await, before);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn real_workspace_refuses_fixture_runs_and_writes_nothing(owner: PgPool) {
    let ids = real(&owner).await;
    let api = storage::testkit::role_pool(&owner, "desk_api").await;
    let before = counts(&owner).await;
    let idem: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.idempotency_record")
        .fetch_one(&owner)
        .await
        .unwrap();
    let err = start_run(
        &api,
        ids.tenant,
        &repo("fixtures"),
        &repo("strategies"),
        fixture_input(&ids),
        &domain::time::SystemClock,
    )
    .await
    .unwrap_err();
    match err {
        StorageError::Api(e) => {
            assert_eq!(e.code, ErrorCode::Conflict);
            assert_eq!(e.message, REFUSAL);
        }
        other => panic!("expected 409, got {other:?}"),
    }
    assert_eq!(counts(&owner).await, before);
    let idem_after: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.idempotency_record")
        .fetch_one(&owner)
        .await
        .unwrap();
    assert_eq!(idem_after, idem);

    // A Market start is not refused: it reaches its own checks (no data here).
    let at: DateTime<Utc> = "2026-12-01T15:00:00Z".parse().unwrap();
    let market = start_market_run(
        &api,
        ids.tenant,
        StartMarketRunInput {
            mandate_id: ids.mandate,
            symbol: "AAPL".into(),
            trigger: "manual".into(),
            idempotency_key: "real-market".into(),
        },
        &repo("strategies"),
        std::sync::Arc::new(NoCalibration),
        at,
        false,
    )
    .await;
    // The real workspace's paper account routes to the simulator until a person connects
    // Alpaca: the Market start stops at its own routing check, not at the fixture refusal.
    match market {
        Err(StorageError::Api(e)) => assert_eq!(e.code, ErrorCode::PolicyRejected),
        other => panic!("expected the routing check, got {other:?}"),
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn demo_seed_still_starts_fixture_runs_and_keeps_its_rows(owner: PgPool) {
    let t = storage::testkit::seeded(&owner).await;
    let c = counts(&owner).await;
    // tenant..broker_connection: the seed's rows exactly; no mandate_discovery row.
    assert_eq!(&c[..14], &[1, 1, 1, 2, 1, 1, 1, 1, 1, 0, 6, 9, 9, 3]);
    let (kind, next, name, versions, digest): (String, i64, String, Vec<String>, String) =
        sqlx::query_as(
            "SELECT t.workspace_kind, s.next_number, v.name, v.strategy_version_ids, v.policy_digest
               FROM desk.tenant t JOIN desk.run_display_seq s USING (tenant_id)
               JOIN desk.mandate_version v USING (tenant_id)",
        )
        .fetch_one(&owner)
        .await
        .unwrap();
    assert_eq!(
        (kind.as_str(), next, name.as_str()),
        ("demo", 1042, "Event-driven equities")
    );
    assert_eq!(versions, ["event-continuation@3"]);
    let fields = json!({
        "name": "Event-driven equities", "capital": "2050.00", "planned_loss": "25.00",
        "stress_limit": "55.00", "daily_loss": "100.00", "daily_model_budget": "3.00",
        "strategy": "Event continuation", "authority": "review",
    });
    assert_eq!(
        digest,
        seed::policy_digest(&fields, &MandatePolicy::default())
    );

    let api = storage::testkit::role_pool(&owner, "desk_api").await;
    let out = start_run(
        &api,
        t.ids.tenant,
        &repo("fixtures"),
        &repo("strategies"),
        fixture_input(&t.ids),
        &domain::time::SystemClock,
    )
    .await
    .unwrap();
    assert_eq!(out.display_id, "R-1042");
    let mut tx = tx::scoped(&api, t.ids.tenant).await.unwrap();
    let summary = storage::summary::account_summary(&mut tx, t.ids.paper_account)
        .await
        .unwrap();
    assert_eq!(summary.workspace_kind, Some(WorkspaceKind::Demo));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn real_summary_reads_the_venue_calendar(owner: PgPool) {
    let ids = real(&owner).await;
    let api = storage::testkit::role_pool(&owner, "desk_api").await;
    let worker = storage::testkit::role_pool(&owner, "desk_worker").await;
    let at: DateTime<Utc> = "2026-12-01T15:00:00Z".parse().unwrap();

    let mut t = tx::scoped(&api, ids.tenant).await.unwrap();
    let s = storage::summary::account_summary_at(&mut t, ids.paper_account, at)
        .await
        .unwrap();
    t.commit().await.unwrap();
    assert_eq!(s.workspace_kind, Some(WorkspaceKind::Real));
    assert_eq!(s.session_label, "Market closed");
    assert_eq!(s.market_session, MarketSession::Closed);

    let mut w = tx::scoped(&worker, ids.tenant).await.unwrap();
    storage::market_data::record_sessions(
        &mut w,
        ids.connections[1],
        &[TradingSession {
            date: "2026-12-01".parse().unwrap(),
            open_at: "2026-12-01T14:30:00Z".parse().unwrap(),
            close_at: "2026-12-01T21:00:00Z".parse().unwrap(),
        }],
        at,
    )
    .await
    .unwrap();
    w.commit().await.unwrap();

    let mut t = tx::scoped(&api, ids.tenant).await.unwrap();
    let s = storage::summary::account_summary_at(&mut t, ids.paper_account, at)
        .await
        .unwrap();
    assert_eq!(
        s.session_label,
        "Tuesday, December 1, 2026 · Market session"
    );
    assert_eq!(s.market_session, MarketSession::Regular);
    let closed = storage::summary::account_summary_at(
        &mut t,
        ids.paper_account,
        "2026-12-01T22:00:00Z".parse().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(closed.market_session, MarketSession::Closed);
    assert!(!closed.session_label.contains("Synthetic"));
}
