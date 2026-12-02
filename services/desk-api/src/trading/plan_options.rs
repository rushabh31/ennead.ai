//! Ennead_8 plan negotiation through the router (A §4.2, §4.3, §5.6): `getPlanOptions` and
//! `approveDecision` with `plan_override`. Handlers run on the `desk_api` pool; the owner pool only
//! seeds. Golden values come from `contracts/test-vectors/plan-negotiation.json`. No venue is
//! contacted: the live case stops at T1 (Alpaca live has never been exercised against the real
//! service, and live Target 2 never has either).
use crate::testkit::{test_config, TestApp};
use crate::AppState;
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use domain::enums::{FixtureId, PaceMode, RunVariant};
use domain::live::{ExpiryChoice, LiveAuthority, LiveLimits};
use domain::time::{FixedClock, SystemClock};
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::path::PathBuf;
use std::sync::Arc;
use storage::research::{self, ResearchData, StartRunInput};

fn repo(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

fn vector() -> Value {
    serde_json::from_str(
        &std::fs::read_to_string(repo("contracts/test-vectors/plan-negotiation.json")).unwrap(),
    )
    .unwrap()
}

fn key(k: &str) -> [(&str, &str); 1] {
    [("idempotency-key", k)]
}

/// A @5 mandate revision (as an edit by label makes now that "Event continuation" maps to @5).
async fn pin_at5(app: &TestApp) {
    let mandate = app.seeded.ids.mandate.as_uuid();
    sqlx::query(
        "INSERT INTO desk.mandate_version
         SELECT (jsonb_populate_record(v, jsonb_build_object('revision', 2,
                 'strategy_version_ids', ARRAY['event-continuation@5']))).*
           FROM desk.mandate_version v WHERE v.mandate_id = $1 AND v.revision = 1",
    )
    .bind(mandate)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE desk.mandate SET active_revision = 2 WHERE mandate_id = $1")
        .bind(mandate)
        .execute(&app.pool)
        .await
        .unwrap();
}

/// A seed-42 full-team `earnings-session-t2` run whose proposal the research worker submitted:
/// (decision id, approve body without an override).
async fn t2_pending(app: &TestApp, tag: &str) -> (String, Value) {
    pin_at5(app).await;
    pending_on(app, FixtureId::EarningsSessionT2, tag).await.1
}

/// A seed-42 full-team run of `fixture` on the seeded mandate with its submitted proposal:
/// (run id, (decision id, approve body)).
pub(crate) async fn pending_on(
    app: &TestApp,
    fixture: FixtureId,
    tag: &str,
) -> (domain::ids::RunId, (String, Value)) {
    let ids = &app.seeded.ids;
    let out = research::start_run(
        &app.api_pool,
        ids.tenant,
        &repo("fixtures"),
        &repo("strategies"),
        StartRunInput {
            mandate_id: ids.mandate,
            fixture,
            variant: RunVariant::FullTeam,
            pace_mode: PaceMode::Seed,
            trigger: "test".into(),
            seed: 42,
            idempotency_key: format!("run-{tag}"),
            request_hash: "h".into(),
            evaluation: None,
        },
        &SystemClock,
    )
    .await
    .unwrap();
    let run = out.run_id;
    let data = ResearchData::load(&repo("fixtures"), &repo("strategies"), fixture).unwrap();
    let mut tr = storage::tx::scoped_read(&app.api_pool, ids.tenant)
        .await
        .unwrap();
    let record = research::run_record(&mut tr, run).await.unwrap();
    let m = research::mandate_state(&mut tr, record.mandate_id, None, Some(run))
        .await
        .unwrap();
    drop(tr);
    let (screen, ranking, _) = data.rank(&m.policy);
    let assessment = research::assess(&data, &screen, &ranking, &m, RunVariant::FullTeam).unwrap();
    let (_, sizing) = assessment.sizing.unwrap();
    let manifest = data
        .manifest(&ranking.selected.as_ref().unwrap().input.strategy_version)
        .unwrap();
    let proposal = strategy::build_proposal(&strategy::BaselineContext {
        fx: &data.fx,
        manifest: &manifest,
        ranking: &ranking,
        sizing: &sizing,
        run_id: run,
        account_id: record.account_id,
        mandate_id: record.mandate_id,
        mandate_revision: record.mandate_revision,
        policy_digest: m.policy_digest.clone(),
        snapshot: &record.snapshot,
        variant: RunVariant::FullTeam,
        expected_model_cost: data.expected_model_cost(RunVariant::FullTeam),
    })
    .unwrap();
    let (status, out) = app
        .internal_post(
            &format!("/internal/v1/runs/{run}/proposals"),
            json!({ "proposal": proposal, "sizing_id": "s", "ranking_id": "r" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{out}");
    let body = json!({
        "proposal_digest": out["proposal_digest"], "account_id": proposal.account_id,
        "environment": "paper", "expires_at": out["expires_at"],
    });
    (
        run,
        (out["decision_id"].as_str().unwrap().to_string(), body),
    )
}

/// The grid point at (stop, target2) of a plan-options body.
fn point<'a>(options: &'a Value, stop: &str, t2: Option<&str>) -> &'a Value {
    options["points"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["stop_trigger"] == stop && p["target2"] == t2.map_or(Value::Null, Value::from))
        .unwrap_or_else(|| panic!("no grid point {stop}/{t2:?}"))
}

fn with_override(body: &Value, stop: &str, t2: Option<&str>, digest: &Value) -> Value {
    let mut body = body.clone();
    body["plan_override"] = json!({"stop_trigger": stop, "target2": t2, "terms_digest": digest});
    body
}

fn without_digest(mut v: Value) -> Value {
    if let Some(map) = v.as_object_mut() {
        map.remove("terms_digest");
    }
    v
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_plan_options_is_the_golden_grid(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (id, _) = t2_pending(&app, "grid").await;
    let (status, o) = app.get(&format!("/v1/decisions/{id}/plan-options")).await;
    assert_eq!(status, StatusCode::OK, "{o}");
    let v = vector();
    assert_eq!(o["decision_id"], id.as_str());
    assert_eq!(o["editable"], true, "{}", o["not_editable_reason"]);
    assert_eq!(o["not_editable_reason"], Value::Null);
    assert_eq!(o["quantity"], v["inputs"]["proposal"]["quantity"]);
    assert_eq!(o["environment"], "paper");
    assert_eq!(o["bounds"], v["bounds"]);
    assert_eq!(
        without_digest(o["crew"].clone()),
        without_digest(v["crew"].clone())
    );
    let points = o["points"].as_array().unwrap();
    assert_eq!(points.len(), 104);
    let expected = v["points"].as_array().unwrap();
    for (i, (got, want)) in points.iter().zip(expected).enumerate() {
        assert_eq!(
            without_digest(got.clone()),
            without_digest(want.clone()),
            "point {i}"
        );
    }
    // The crew point is in the grid with the same digest.
    let crew = point(&o, "49.50", Some("51.10"));
    assert_eq!(crew["terms_digest"], o["crew"]["terms_digest"]);
    assert_eq!(crew["is_crew"], true);
}

/// The accept path, its idempotent replay, and a different override on the same key.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_plan_options_override_approves_once(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (id, body) = t2_pending(&app, "accept").await;
    let (_, o) = app.get(&format!("/v1/decisions/{id}/plan-options")).await;
    let p = point(&o, "49.60", Some("51.00"));
    assert_eq!(p["blocking"], false, "{p}");
    let approve = format!("/v1/decisions/{id}/approve");
    let request = with_override(&body, "49.60", Some("51.00"), &p["terms_digest"]);
    let (status, out) = app
        .post(&approve, request.clone(), &key("approve-plan-0001"))
        .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["disposition"], "approved");
    assert_eq!(out["replayed"], false);
    let (status, again) = app.post(&approve, request, &key("approve-plan-0001")).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["replayed"], true);
    let other = point(&o, "49.65", Some("51.00"));
    let (status, conflict) = app
        .post(
            &approve,
            with_override(&body, "49.65", Some("51.00"), &other["terms_digest"]),
            &key("approve-plan-0001"),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    assert_eq!(conflict["code"], "IDEMPOTENCY_CONFLICT");

    let (_, d) = app.get(&format!("/v1/decisions/{id}")).await;
    assert_eq!(d["amendment"]["stop_trigger"], "49.60");
    assert_eq!(d["amendment"]["target2"], "51.00");
    assert_eq!(d["amendment"]["terms_digest"], p["terms_digest"]);
    assert_eq!(d["effective"]["stop_trigger"], "49.60");
    assert_eq!(
        d["proposal"]["stop_trigger"], "49.50",
        "the proposal is untouched"
    );
    assert_eq!(d["proposal_digest"], body["proposal_digest"]);
    let amendments: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.decision_amendment")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(amendments, 1);
    // Approved: the options answer, but no longer editable, with the crew point only.
    let (status, after) = app.get(&format!("/v1/decisions/{id}/plan-options")).await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(after["editable"], false);
    assert_eq!(after["points"].as_array().unwrap().len(), 1);
}

/// Rulings §21: a stale terms digest is 412 PRECONDITION_FAILED carrying the fresh point; an
/// off-grid or out-of-bounds point is 422 on its field (vector `off_grid`), never clamped.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_plan_options_stale_digest_and_off_grid(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (id, body) = t2_pending(&app, "stale").await;
    let (_, o) = app.get(&format!("/v1/decisions/{id}/plan-options")).await;
    let approve = format!("/v1/decisions/{id}/approve");
    let fresh = point(&o, "49.60", Some("51.00"));
    let stale = point(&o, "49.65", Some("51.00"));
    let (status, out) = app
        .post(
            &approve,
            with_override(&body, "49.60", Some("51.00"), &stale["terms_digest"]),
            &key("approve-stale-0001"),
        )
        .await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED, "{out}");
    assert_eq!(out["code"], "PRECONDITION_FAILED");
    assert_eq!(out["current"]["terms_digest"], fresh["terms_digest"]);
    assert_eq!(out["current"]["stop_trigger"], "49.60");

    for (i, case) in vector()["off_grid"].as_array().unwrap().iter().enumerate() {
        let o = &case["plan_override"];
        let request = with_override(
            &body,
            o["stop_trigger"].as_str().unwrap(),
            o["target2"].as_str(),
            &fresh["terms_digest"],
        );
        let k = format!("approve-offgrid-000{i}");
        let (status, out) = app.post(&approve, request, &key(&k)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "case {i}: {out}");
        assert_eq!(out["code"], case["expect"]["code"], "case {i}");
        assert_eq!(
            out["violations"][0]["field"], case["expect"]["field"],
            "case {i}: {out}"
        );
    }
    // Step 12: a blocking loss issue is 422 POLICY_REJECTED, gate LOSS_LIMIT, issue texts listed.
    let over = point(&o, "49.35", Some("50.90"));
    assert_eq!(over["blocking"], true, "{over}");
    let (status, out) = app
        .post(
            &approve,
            with_override(&body, "49.35", Some("50.90"), &over["terms_digest"]),
            &key("approve-loss-0001"),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{out}");
    assert_eq!(out["code"], "POLICY_REJECTED");
    assert_eq!(out["gate"], "LOSS_LIMIT", "{out}");
    assert_eq!(
        out["violations"][0]["message"], over["issues"][0]["text"],
        "{out}"
    );
    let amendments: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.decision_amendment")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(amendments, 0);
    let (status, _) = app
        .get("/v1/decisions/00000000-0000-4000-8000-00000000dead/plan-options")
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Human-only (A §5.6): the service token is 401 on the plan routes, and a session without
/// trade:approve is 403.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_plan_options_is_for_a_signed_in_person(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (id, body) = t2_pending(&app, "human").await;
    let options = format!("/v1/decisions/{id}/plan-options");
    let (_, o) = app.get(&options).await;
    let crew = o["crew"]["terms_digest"].clone();
    let approve = format!("/v1/decisions/{id}/approve");
    let request = with_override(&body, "49.50", Some("51.10"), &crew);

    let service = format!("Bearer {}", app.service_token);
    let tenant = app.seeded.ids.tenant.to_string();
    let as_service = [
        ("authorization", service.as_str()),
        ("x-desk-tenant", tenant.as_str()),
        ("idempotency-key", "approve-service-0001"),
    ];
    let (status, _) = app.request(Method::GET, &options, None, &as_service).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = app
        .request(Method::POST, &approve, Some(request.clone()), &as_service)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // Nothing of it under /internal either.
    let (status, _) = app
        .internal_get(&format!("/internal/v1/decisions/{id}/plan-options"))
        .await;
    assert!(
        status == StatusCode::NOT_FOUND || status == StatusCode::METHOD_NOT_ALLOWED,
        "{status}"
    );

    let ids = &app.seeded.ids;
    let token =
        storage::seed::issue_session(&app.pool, ids.tenant, ids.user, &["research:read"], 1)
            .await
            .unwrap();
    let auth = format!("Bearer {token}");
    let reader = [
        ("authorization", auth.as_str()),
        ("idempotency-key", "approve-reader-0001"),
    ];
    let (status, out) = app.request(Method::GET, &options, None, &reader).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{out}");
    let (status, out) = app
        .request(Method::POST, &approve, Some(request), &reader)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{out}");
    let approvals: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.approval")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(approvals, 0);
}

// ---- live -----------------------------------------------------------------

/// Years ahead of the database clock (the unlock trigger reads the database's `now()`); a
/// Monday, 10:00 New York time. Same setup as `crates/storage/tests/market_live.rs`.
fn live_now() -> DateTime<Utc> {
    "2036-12-01T15:00:00Z".parse().unwrap()
}

/// TEST-ONLY calibration, built here; production never loads one.
struct TestCalibration;

impl storage::scoring::ScoringSource for TestCalibration {
    fn label(&self) -> &str {
        "TEST-ONLY calibration"
    }

    fn calibration(&self, _: &str, version: &str) -> Option<storage::scoring::Calibration> {
        (version == "range-breakout@3").then_some(storage::scoring::Calibration {
            ev_net: Some(dec!(12.00)),
            lower_bound: Some(dec!(3.00)),
            es95: Some(dec!(20.00)),
            model_support: true,
            capacity_ok: true,
            stress_ok: true,
            lambda: dec!(0.10),
            reserved_capital: dec!(1000),
        })
    }
}

/// A live account that meets (b)-(d): the five steps, GO LIVE, a session authority, the Alpaca
/// live connection; fresh AAPL market data; range-breakout@3 approved for live. Returns the
/// pending live decision of a Market run started with the operator flag on (a).
async fn live_pending(app: &TestApp) -> String {
    use market::session::TradingSession;
    use market::source::{MarketBar, MarketQuote};
    use storage::live_access::{self, BrokerInput, BrokerReading, LiveBroker};
    use storage::market_data as md;

    let ids = &app.seeded.ids;
    let (tenant, user, api) = (ids.tenant, ids.user, &app.api_pool);
    let mandate = uuid::Uuid::new_v4();
    let (paper_mandate, live, account) = (ids.mandate, ids.live_account, ids.paper_account);
    sqlx::raw_sql(&format!(
        "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment,
           current_revision, active_revision)
         VALUES ('{tenant}', '{mandate}', '{live}', 'live', 1, 1);
         INSERT INTO desk.mandate_version (tenant_id, mandate_id, revision, status, name,
           capital_usd, planned_loss_usd, stress_limit_usd, daily_loss_usd,
           daily_model_budget_usd, authority, strategy_version_ids, policy, policy_digest)
         SELECT tenant_id, '{mandate}', 1, 'active', 'Live market', capital_usd,
           planned_loss_usd, stress_limit_usd, daily_loss_usd, daily_model_budget_usd,
           'review', ARRAY['event-continuation@4','range-breakout@3','trend-following@5'],
           jsonb_set(policy, '{{allowed_symbols}}', '[\"AAPL\"]'), policy_digest
           FROM desk.mandate_version WHERE mandate_id = '{paper_mandate}' AND revision = 1;
         INSERT INTO desk.mandate_allocation (tenant_id, mandate_id, available_usd)
         VALUES ('{tenant}', '{mandate}', 2050);
         INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
           mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
           idempotency_key, request_hash, created_at)
         VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 'R-3001', '{account}',
           'paper', '{paper_mandate}', 1, 'full_team', 'earnings-session', 'test', 'Closed', '[]',
           'proof-run', 'h', now());
         INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, trade_id, status, body,
           journal_watermark, usage_watermark)
         VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 1, gen_random_uuid(),
           'final', '{{\"net_contribution\":\"26.40\",\"open_quantity\":0,
                      \"reconciled_at\":\"2026-11-20T16:00:00Z\"}}', 'j', 'u');"
    ))
    .execute(&app.pool)
    .await
    .unwrap();
    let now = live_now();
    live_access::save_broker(
        api,
        tenant,
        user,
        BrokerInput {
            broker: LiveBroker::Alpaca,
            alias: "Main".into(),
            credential_ref: "vault:live-key".into(),
        },
        true,
        now,
    )
    .await
    .unwrap();
    live_access::save_limits(
        api,
        tenant,
        user,
        LiveLimits {
            capital: dec!(1000),
            planned_loss: dec!(25),
            stress_limit: dec!(55),
            daily_loss: dec!(100),
        },
        true,
        now,
    )
    .await
    .unwrap();
    live_access::save_authority(
        api,
        tenant,
        user,
        LiveAuthority::Review,
        ExpiryChoice::Session,
        true,
        now,
    )
    .await
    .unwrap();
    live_access::unlock(
        api,
        tenant,
        user,
        "GO LIVE",
        BrokerReading {
            broker_account_ref: "LIVE-1".into(),
            cash: dec!(5000),
            positions: Vec::new(),
        },
        true,
        now,
    )
    .await
    .unwrap();

    // Fresh AAPL data on the live Alpaca connection, in an open session.
    let c: uuid::Uuid = sqlx::query_scalar(&format!(
        "SELECT connection_id FROM desk.broker_connection
          WHERE account_id = '{live}' AND broker = 'alpaca'"
    ))
    .fetch_one(&app.pool)
    .await
    .unwrap();
    let c = domain::ids::ConnectionId::from_uuid(c);
    let mut w = storage::tx::scoped(api, tenant).await.unwrap();
    md::set_universe(&mut w, c, &market::Universe::new(["AAPL"]).unwrap(), None)
        .await
        .unwrap();
    w.commit().await.unwrap();
    let worker = storage::testkit::role_pool(&app.pool, "desk_worker").await;
    let open: DateTime<Utc> = "2036-12-01T14:30:00Z".parse().unwrap();
    let mut w = storage::tx::scoped(&worker, tenant).await.unwrap();
    md::record_sessions(
        &mut w,
        c,
        &[TradingSession {
            date: "2036-12-01".parse().unwrap(),
            open_at: open,
            close_at: "2036-12-01T21:00:00Z".parse().unwrap(),
        }],
        now,
    )
    .await
    .unwrap();
    let ts = now - Duration::seconds(1);
    md::record_quotes(
        &mut w,
        c,
        &[MarketQuote {
            symbol: "AAPL".into(),
            bid: dec!(189.30),
            ask: dec!(189.37),
            bid_size: dec!(2),
            ask_size: dec!(3),
            venue_ts: ts,
            received_at: ts,
            feed: "iex".into(),
        }],
    )
    .await
    .unwrap();
    let bars: Vec<MarketBar> = (0..30)
        .map(|i| {
            let start = open + Duration::minutes(i);
            let px = dec!(189.00) + rust_decimal::Decimal::from(i) * dec!(0.01);
            let (close, high) = if i == 29 {
                (dec!(189.50), dec!(189.55))
            } else {
                (px, px + dec!(0.05))
            };
            MarketBar {
                symbol: "AAPL".into(),
                start,
                open: px,
                high,
                low: px - dec!(0.05),
                close,
                volume: dec!(1000),
                trade_count: Some(10),
                vwap: Some(px),
                received_at: start + Duration::minutes(1),
                feed: "iex".into(),
            }
        })
        .collect();
    md::record_bars(&mut w, c, &bars, now).await.unwrap();
    w.commit().await.unwrap();

    // A person approves the market strategy version for live entries.
    let version = "range-breakout@3";
    let digest: String = sqlx::query_scalar(
        "SELECT content_digest FROM desk.strategy_version WHERE strategy_version_id = $1",
    )
    .bind(version)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    storage::strategy_approval::approve(
        api,
        tenant,
        user,
        version,
        storage::strategy_approval::ApproveStrategyInput {
            confirm: storage::strategy_approval::approve_phrase(version),
            content_digest: digest,
            note: None,
        },
        Some(format!("approve-strategy-{version}")),
        now,
    )
    .await
    .unwrap();

    let out = storage::market_runs::start_market_run(
        api,
        tenant,
        storage::market_runs::StartMarketRunInput {
            mandate_id: domain::ids::MandateId::from_uuid(mandate),
            symbol: "AAPL".into(),
            trigger: "manual".into(),
            idempotency_key: "live-plan-run".into(),
        },
        &repo("strategies"),
        Arc::new(TestCalibration),
        now,
        true,
    )
    .await
    .unwrap();
    assert_eq!(out.status, "Review ready", "{out:?}");
    // The indicative quote, re-observed just before the approval (FIX-MKT2 freshness).
    sqlx::query(
        "INSERT INTO desk.market_observation (tenant_id, connection_id, symbol, kind, venue_ts,
                   received_at, feed, bid, ask, bid_size, ask_size)
         SELECT tenant_id, connection_id, symbol, kind, $1, $1, feed, bid, ask, bid_size, ask_size
           FROM desk.market_observation WHERE kind = 'quote'
          ORDER BY venue_ts DESC LIMIT 1
         ON CONFLICT DO NOTHING",
    )
    .bind(now + Duration::seconds(9))
    .execute(&app.pool)
    .await
    .unwrap();
    out.decision_id.expect("a decision").to_string()
}

/// The router at the live clock with the operator flag set as given.
fn live_router(app: &TestApp, operator: bool) -> axum::Router {
    let mut state = AppState::new(
        app.api_pool.clone(),
        crate::ApiConfig {
            live_trading: operator,
            ..test_config(&app.service_token)
        },
    );
    state.clock = Arc::new(FixedClock(live_now() + Duration::seconds(10)));
    crate::router(state)
}

/// Live: an override with the operator flag off is LIVE_DISABLED (a); with the flag on and
/// (b)-(d) met it approves. The Market range-breakout@3 decision has no final target, so the
/// override moves the stop only (target2 null). Paper-safe: nothing reaches a venue.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_plan_options_live_override_needs_the_operator_flag(pool: PgPool) {
    let mut app = TestApp::new(pool).await;
    let id = live_pending(&app).await;
    app.router = live_router(&app, true);
    let (status, o) = app.get(&format!("/v1/decisions/{id}/plan-options")).await;
    assert_eq!(status, StatusCode::OK, "{o}");
    assert_eq!(o["environment"], "live");
    assert_eq!(o["editable"], true, "{}", o["not_editable_reason"]);
    assert_eq!(o["bounds"]["target2"], Value::Null);
    let crew_stop: rust_decimal::Decimal =
        o["crew"]["stop_trigger"].as_str().unwrap().parse().unwrap();
    let chosen = o["points"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| {
            p["is_crew"] == false
                && p["blocking"] == false
                && p["stop_trigger"]
                    .as_str()
                    .unwrap()
                    .parse::<rust_decimal::Decimal>()
                    .unwrap()
                    > crew_stop
        })
        .unwrap_or_else(|| panic!("no tighter non-blocking stop: {o}"))
        .clone();
    let (_, d) = app.get(&format!("/v1/decisions/{id}")).await;
    let mut body = json!({
        "proposal_digest": d["proposal_digest"], "account_id": d["proposal"]["account_id"],
        "environment": "live", "expires_at": d["expires_at"], "live_acknowledged": true,
    });
    body["plan_override"] = json!({
        "stop_trigger": chosen["stop_trigger"], "target2": null,
        "terms_digest": chosen["terms_digest"],
    });
    let approve = format!("/v1/decisions/{id}/approve");

    app.router = live_router(&app, false);
    let (status, out) = app
        .post(&approve, body.clone(), &key("approve-live-off-0001"))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{out}");
    assert_eq!(out["code"], "LIVE_DISABLED");

    app.router = live_router(&app, true);
    let (status, out) = app.post(&approve, body, &key("approve-live-on-0001")).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["disposition"], "approved");
    let (_, d) = app.get(&format!("/v1/decisions/{id}")).await;
    assert_eq!(d["amendment"]["stop_trigger"], chosen["stop_trigger"]);
    assert_eq!(d["amendment"]["target2"], Value::Null);
    let intents: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM desk.order_intent WHERE environment = 'live' AND gateway = 'alpaca_live'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(
        intents, 1,
        "reserved for the gateway; nothing was sent to a venue"
    );
}
