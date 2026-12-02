//! Real desk package E: desk-status and discovery route tests (platform area).
use super::*;
use sqlx::PgPool;

/// The contract's required keys of `schema` (desk-api.v1.yaml), and nothing outside its
/// properties for the `additionalProperties: false` schemas.
fn assert_shape(body: &Value, required: &[&str], closed: bool, what: &str) {
    let obj = body.as_object().unwrap_or_else(|| panic!("{what}: {body}"));
    for k in required {
        assert!(obj.contains_key(*k), "{what}: missing {k}: {body}");
    }
    if closed {
        for k in obj.keys() {
            assert!(required.contains(&k.as_str()), "{what}: extra {k}: {body}");
        }
    }
}

const DISCOVERY: &[&str] = &["connection_id", "policy", "revision", "scan"];
const POLICY: &[&str] = &[
    "enabled",
    "min_price",
    "min_dollar_volume",
    "max_spread_bp",
    "max_watch",
    "max_new_per_day",
    "use_screener",
    "pins",
    "excludes",
];
const SCAN: &[&str] = &[
    "scan_id",
    "session_date",
    "policy_revision",
    "source_status",
    "considered",
    "passed_filter",
    "calibrated",
    "with_edge",
    "digest",
    "finished_at",
];
const CANDIDATE: &[&str] = &[
    "instrument_id",
    "sym",
    "name",
    "strategy",
    "strategy_version",
    "v",
    "score",
    "edge",
    "tail",
    "state",
    "why",
    "candidate_rank",
    "pairs",
];
const DESK_STATUS: &[&str] = &[
    "workspace_kind",
    "stage",
    "stage_reason",
    "market",
    "feed",
    "discovery",
    "watching",
    "lifecycle",
    "autonomy",
    "as_of",
];

fn policy(max_watch: u32, pins: &[&str]) -> Value {
    json!({"enabled": true, "min_price": "5.00", "min_dollar_volume": "2000000.00",
           "max_spread_bp": "10", "max_watch": max_watch, "max_new_per_day": 5,
           "use_screener": true, "pins": pins, "excludes": []})
}

async fn session(app: &TestApp, scopes: &[&str]) -> String {
    storage::seed::issue_session(
        &app.pool,
        app.seeded.ids.tenant,
        app.seeded.ids.user,
        scopes,
        1,
    )
    .await
    .unwrap()
}

/// Live access step 1 (the live Alpaca connection), then an unlock written directly: this test
/// only needs "unlocked" to observe the re-lock.
async fn unlocked_live_connection(app: &TestApp) -> String {
    let (status, step) = app
        .request(
            Method::PUT,
            "/v1/live-access/broker",
            Some(json!({"broker": "Alpaca", "alias": "Main", "ref": "vault:alpaca-live"})),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{step}");
    let (_, live) = app.get("/v1/connections?environment=live").await;
    let id = live["items"][0]["connection_id"]
        .as_str()
        .unwrap()
        .to_owned();
    owner_sql(
        app,
        "UPDATE desk.live_access SET capital_usd = 1000, planned_loss_usd = 20,
                stress_limit_usd = 50, daily_loss_usd = 80, limits_saved_at = now(),
                authority = 'review', expiry_choice = '7d',
                authority_expires_at = now() + interval '7 days',
                unlocked_at = now(),
                unlocked_by = (SELECT user_id FROM desk.app_user WHERE tenant_id = $1 LIMIT 1)
          WHERE tenant_id = $1",
    )
    .await;
    assert!(unlocked(app).await);
    id
}

async fn unlocked(app: &TestApp) -> bool {
    sqlx::query_scalar("SELECT unlocked_at IS NOT NULL FROM desk.live_access WHERE tenant_id = $1")
        .bind(app.seeded.ids.tenant.as_uuid())
        .fetch_one(&app.pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn platform_get_and_put_discovery(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let path = format!(
        "/v1/connections/{}/discovery",
        app.seeded.ids.connections[1]
    );
    let (status, body) = app.get(&path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_shape(&body, DISCOVERY, true, "Discovery");
    assert_shape(&body["policy"], POLICY, true, "DiscoveryPolicy");
    assert_eq!(
        (body["revision"].clone(), body["scan"].clone()),
        (json!(0), Value::Null)
    );

    let (status, saved) = app
        .request(Method::PUT, &path, Some(policy(12, &["AAPL"])), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_shape(&saved, DISCOVERY, true, "Discovery");
    assert_eq!(saved["revision"], json!(1));
    assert_eq!(saved["policy"]["max_watch"], json!(12));
    assert_eq!(saved["policy"]["pins"], json!(["AAPL"]));
    assert_eq!(app.get(&path).await.1, saved);
    // One activity row per save (storage writes it, with the actor).
    let saved_rows = activity_messages(&app)
        .await
        .into_iter()
        .filter(|m| m.contains("Discovery"))
        .collect::<Vec<_>>();
    assert_eq!(saved_rows.len(), 1, "{saved_rows:?}");
    assert!(saved_rows[0].contains("Discovery policy saved (revision 1)"));

    // Bounds: 422 with the message.
    for bad in [
        policy(0, &[]),
        policy(51, &[]),
        policy(5, &["SYN:KITE"]),
        policy(5, &["aapl"]),
    ] {
        let (status, err) = app.request(Method::PUT, &path, Some(bad), &[]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    }
    let mut extra = policy(5, &[]);
    extra["surprise"] = json!(true);
    let (status, _) = app.request(Method::PUT, &path, Some(extra), &[]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn platform_discovery_scopes_tenants_and_callers(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let path = format!(
        "/v1/connections/{}/discovery",
        app.seeded.ids.connections[1]
    );
    // Missing scope.
    let reader = session(&app, &["research:read"]).await;
    assert_eq!(
        as_token(&app, &reader, Method::GET, &path, None, &[])
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let read_only = session(&app, &["connection:read"]).await;
    assert_eq!(
        as_token(
            &app,
            &read_only,
            Method::PUT,
            &path,
            Some(policy(5, &[])),
            &[]
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    // Another tenant's connection is not found.
    let other = other_tenant(&app).await;
    for (method, body) in [(Method::GET, None), (Method::PUT, Some(policy(5, &[])))] {
        let (status, err) = as_token(&app, &other.token, method, &path, body, &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{err}");
    }
    // The research worker's service token cannot call the public routes.
    let service = format!("Bearer {}", app.service_token);
    let tenant = app.seeded.ids.tenant.to_string();
    let headers = [
        ("authorization", service.as_str()),
        ("x-desk-tenant", tenant.as_str()),
    ];
    let mandate = format!("/v1/mandates/{}/discovery", app.seeded.ids.mandate);
    for (p, body) in [
        (path.as_str(), policy(5, &[])),
        (mandate.as_str(), json!({"follow_discovery": true})),
    ] {
        let (status, _) = app.request(Method::PUT, p, Some(body), &headers).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{p}");
    }
    assert_eq!(app.get(&path).await.1["revision"], json!(0));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn platform_put_discovery_relocks_live_and_not_paper(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let live = unlocked_live_connection(&app).await;
    // Paper: no re-lock.
    let paper = format!(
        "/v1/connections/{}/discovery",
        app.seeded.ids.connections[1]
    );
    let (status, body) = app
        .request(Method::PUT, &paper, Some(policy(10, &[])), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(unlocked(&app).await, "a paper save must not re-lock");
    // Live without live:unlock: 403, still unlocked.
    let path = format!("/v1/connections/{live}/discovery");
    let writer = session(&app, &["connection:write", "connection:read"]).await;
    let (status, err) = as_token(
        &app,
        &writer,
        Method::PUT,
        &path,
        Some(policy(10, &[])),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{err}");
    assert!(unlocked(&app).await);
    // The owner (live:unlock) saves; the live account locks in the same transaction.
    let (status, body) = app
        .request(Method::PUT, &path, Some(policy(10, &[])), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!unlocked(&app).await, "a live save must re-lock");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn platform_put_mandate_discovery(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let path = format!("/v1/mandates/{}/discovery", app.seeded.ids.mandate);
    let (status, body) = app
        .request(
            Method::PUT,
            &path,
            Some(json!({"follow_discovery": true})),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["follow_discovery"], json!(true));
    assert_eq!(body["mandate_id"], json!(app.seeded.ids.mandate));
    let follows: bool = sqlx::query_scalar(
        "SELECT follow_discovery FROM desk.mandate_discovery WHERE mandate_id = $1",
    )
    .bind(app.seeded.ids.mandate.as_uuid())
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert!(follows);
    assert!(activity_messages(&app)
        .await
        .iter()
        .any(|m| m.ends_with("Trades the crew's shortlist")));

    let (status, _) = app
        .request(
            Method::PUT,
            &path,
            Some(json!({"follow_discovery": "yes"})),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let reader = session(&app, &["research:read"]).await;
    let body = Some(json!({"follow_discovery": false}));
    assert_eq!(
        as_token(&app, &reader, Method::PUT, &path, body.clone(), &[])
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let other = other_tenant(&app).await;
    assert_eq!(
        as_token(&app, &other.token, Method::PUT, &path, body, &[])
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    // A paper mandate does not re-lock the live account.
    unlocked_live_connection(&app).await;
    let (status, _) = app
        .request(
            Method::PUT,
            &path,
            Some(json!({"follow_discovery": false})),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(unlocked(&app).await);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn platform_live_mandate_follow_relocks(pool: PgPool) {
    let app = TestApp::new(pool).await;
    unlocked_live_connection(&app).await;
    let (status, draft) = app
        .post(
            &format!("/v1/accounts/{}/mandates", app.seeded.ids.live_account),
            json!({"name": "Live idea", "capital": "1000", "planned_loss": "20",
                   "stress_limit": "50", "daily_loss": "80", "daily_model_budget": "2",
                   "strategy": "Range breakout", "authority": "review"}),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{draft}");
    let path = format!(
        "/v1/mandates/{}/discovery",
        draft["mandate_id"].as_str().unwrap()
    );
    let (status, body) = app
        .request(
            Method::PUT,
            &path,
            Some(json!({"follow_discovery": true})),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !unlocked(&app).await,
        "a live mandate's follow change must re-lock"
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn platform_discovery_proposals_internal_only(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let path = "/internal/v1/discovery/proposals";
    let connection = app.seeded.ids.connections[1];
    let ok =
        json!({"connection_id": connection, "symbols": ["AAPL", "MSFT"], "reason_code": "news"});
    let (status, body) = app.internal_post(path, ok.clone()).await;
    assert_eq!((status, body), (StatusCode::NO_CONTENT, Value::Null));
    // Duplicates are ignored.
    assert_eq!(
        app.internal_post(path, ok.clone()).await.0,
        StatusCode::NO_CONTENT
    );
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.discovery_proposal")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(rows, 2);
    let eleven: Vec<String> = (0..11)
        .map(|i| format!("A{}", (b'A' + i) as char))
        .collect();
    for bad in [
        json!({"connection_id": connection, "symbols": eleven, "reason_code": "news"}),
        json!({"connection_id": connection, "symbols": [], "reason_code": "news"}),
        json!({"connection_id": connection, "symbols": ["SYN:KITE"], "reason_code": "news"}),
        json!({"connection_id": connection, "symbols": ["AAPL"], "reason_code": "rumour"}),
        json!({"connection_id": uuid::Uuid::new_v4(), "symbols": ["AAPL"], "reason_code": "news"}),
    ] {
        let (status, err) = app.internal_post(path, bad.clone()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad} {err}");
    }
    // Two stored plus nine new is eleven for the session date: 422, and nothing is stored.
    let nine: Vec<String> = (0..9).map(|i| format!("B{}", (b'A' + i) as char)).collect();
    let (status, err) = app
        .internal_post(
            path,
            json!({"connection_id": connection, "symbols": nine, "reason_code": "news"}),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.discovery_proposal")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(rows, 2);
    // A user session cannot call the internal route.
    let (status, _) = app.post(path, ok, &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// rd_fix m3: proposals feed paper only; a live connection is a 422 and stores nothing.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn platform_discovery_proposals_refuse_a_live_connection(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let live = unlocked_live_connection(&app).await;
    let (status, err) = app
        .internal_post(
            "/internal/v1/discovery/proposals",
            json!({"connection_id": live, "symbols": ["AAPL"], "reason_code": "news"}),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.discovery_proposal")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}

/// A finished scan on the paper Alpaca connection, written as the worker writes it.
async fn record_scan(app: &TestApp) {
    // No universe row: a scan that added no symbol is still the account's newest scan (E).
    let (tenant, connection) = (app.seeded.ids.tenant, app.seeded.ids.connections[1]);
    let worker = storage::testkit::role_pool(&app.pool, "desk_worker").await;
    let mut t = tx::scoped(&worker, tenant).await.unwrap();
    let row = |symbol: &str, rank: i32, state: &str, reason: Option<&str>| {
        storage::discovery::CandidateRow {
            symbol: symbol.into(),
            name: (symbol == "AAPL").then(|| "Apple Inc.".into()),
            origins: vec!["base".into()],
            rank,
            state: state.into(),
            reason_code: reason.map(Into::into),
            last_price: None,
            prev_dollar_volume: None,
            spread_bp: None,
            calibration_id: None,
            strategy_version_id: None,
            score_bp: None,
            ev_net: None,
            es95: None,
            lower_bound: None,
            valid_until: None,
        }
    };
    storage::discovery::record_scan(
        &mut t,
        connection,
        storage::discovery::NewScan {
            session_date: chrono::NaiveDate::from_ymd_opt(2026, 12, 2).unwrap(),
            policy_revision: 0,
            policy: market::discovery::DiscoveryPolicy::default(),
            source_status: [("base".to_string(), "ok".to_string())].into(),
            considered: 2,
            passed_filter: 1,
            calibrated: 0,
            with_edge: 0,
            digest: format!("sha256:{}", "0".repeat(64)),
            finished_at: Utc.with_ymd_and_hms(2026, 12, 2, 13, 0, 0).unwrap(),
            candidates: vec![
                row("AAPL", 1, "skipped", Some("NOT_CALIBRATED")),
                row("XYZ", 2, "skipped", Some("ILLIQUID")),
            ],
        },
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn research_latest_opportunities_from_discovery(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let path = format!(
        "/v1/accounts/{}/opportunities/latest",
        app.seeded.ids.paper_account
    );
    // Demo, no run, no scan: as today.
    let (status, body) = app.get(&path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"], json!([]));
    assert!(body.get("source").is_none(), "{body}");
    // Real, no scan: 200, empty, from discovery.
    owner_sql(
        &app,
        "UPDATE desk.tenant SET workspace_kind = 'real' WHERE tenant_id = $1",
    )
    .await;
    let (status, body) = app.get(&path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (body["items"].clone(), body["source"].clone()),
        (json!([]), json!("discovery"))
    );

    record_scan(&app).await;
    let (status, body) = app.get(&path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["source"], "discovery");
    assert_eq!(
        (body["run_id"].clone(), body["display_id"].clone()),
        (Value::Null, Value::Null)
    );
    assert_eq!(body["last_evaluation_at"], "2026-12-02T13:00:00Z");
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    for item in items {
        assert_shape(item, CANDIDATE, false, "Candidate");
        assert_eq!(item["state"], "Skipped");
        assert_eq!(item["pairs"], json!([]));
        assert!(!item["why"].as_str().unwrap().is_empty());
    }
    assert_eq!(items[0]["sym"], "AAPL");
    assert_eq!(items[0]["name"], "Apple Inc.");
    assert_eq!(items[0]["reason_code"], "NOT_CALIBRATED");
    // Uncalibrated: no strategy is named, and no fixed trigger sentence.
    assert_eq!(
        (
            items[0]["strategy"].clone(),
            items[0]["strategy_version"].clone(),
            items[0]["v"].clone()
        ),
        (json!(""), json!(""), json!(0))
    );
    assert_eq!(body["next_trigger"], Value::Null);
    assert_eq!(items[1]["name"], "XYZ");
    // getDiscovery shows the scan summary.
    let discovery = format!(
        "/v1/connections/{}/discovery",
        app.seeded.ids.connections[1]
    );
    let (_, d) = app.get(&discovery).await;
    assert_shape(&d["scan"], SCAN, true, "DiscoveryScanSummary");
    assert_eq!(d["scan"]["considered"], json!(2));
    // The same scan answers a demo workspace with no scored run.
    owner_sql(
        &app,
        "UPDATE desk.tenant SET workspace_kind = 'demo' WHERE tenant_id = $1",
    )
    .await;
    assert_eq!(app.get(&path).await.1["source"], "discovery");
}

/// Needs package C2's `storage::desk_status::read`; red (a `todo!` panic) until C2 lands.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn platform_desk_status(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let account = app.seeded.ids.paper_account;
    let path = format!("/v1/accounts/{account}/desk-status");
    // Scope and tenancy first: neither reaches the storage read.
    let writer = session(&app, &["connection:read"]).await;
    assert_eq!(
        as_token(&app, &writer, Method::GET, &path, None, &[])
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, _) = app.get(&format!("{path}?environment=sideways")).await;
    assert!(status.is_client_error(), "{status}");
    let (status, body) = app.get(&path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_shape(&body, DESK_STATUS, true, "DeskStatus");
    assert_eq!(body["workspace_kind"], "demo");
    let other = other_tenant(&app).await;
    assert_eq!(
        as_token(&app, &other.token, Method::GET, &path, None, &[])
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    // The paper account is not of the live book.
    assert_eq!(
        app.get(&format!("{path}?environment=live")).await.0,
        StatusCode::NOT_FOUND
    );
}

/// The web Desk decides real or demo from `AccountSummary.workspace_kind`.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn platform_account_summary_carries_workspace_kind(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let path = format!("/v1/accounts/{}/summary", app.seeded.ids.paper_account);
    let (status, body) = app.get(&path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["workspace_kind"], "demo");
    owner_sql(
        &app,
        "UPDATE desk.tenant SET workspace_kind = 'real' WHERE tenant_id = $1",
    )
    .await;
    let (status, body) = app.get(&path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["workspace_kind"], "real");
}
