//! API1: `listSelectionFunnel` and `listMissedOpportunities` through the router, as `desk_api`.
use crate::testkit::TestApp;
use crate::trading::plan_options::pending_on;
use axum::http::{Method, StatusCode};
use domain::enums::FixtureId;
use serde_json::Value;
use sqlx::PgPool;
use storage::testkit::second_tenant;
use uuid::Uuid;

async fn as_token(app: &TestApp, token: &str, path: &str) -> (StatusCode, Value) {
    let auth = format!("Bearer {token}");
    app.request(Method::GET, path, None, &[("authorization", &auth)])
        .await
}

async fn funnel_row(app: &TestApp, symbol: &str, date: &str, bar: i32) {
    let ids = &app.seeded.ids;
    sqlx::query(
        "INSERT INTO desk.selection_funnel (tenant_id, mandate_id, account_id, environment, symbol,
            session_date, bar, scan_key, qualified, reason_code, pairs, inputs, codes_digest, as_of)
         VALUES ($1, $2, $3, 'paper', $4, $5::date, $6, 'k', false, 'NO_PAIR',
            '[{\"strategy_version\":\"s@1\",\"code\":\"RVOL_LOW\"}]', '{\"spread\":\"0.0200\"}',
            'sha256:x', '2026-11-20T15:00:00Z')",
    )
    .bind(ids.tenant.as_uuid())
    .bind(ids.mandate.as_uuid())
    .bind(ids.paper_account.as_uuid())
    .bind(symbol)
    .bind(date)
    .bind(bar)
    .execute(&app.pool)
    .await
    .unwrap();
}

fn bars(body: &Value) -> Vec<(String, i64)> {
    body["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|r| {
            (
                r["symbol"].as_str().unwrap().into(),
                r["bar"].as_i64().unwrap(),
            )
        })
        .collect()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn research_funnel_is_paged_filtered_and_tenant_scoped(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let account = app.seeded.ids.paper_account;
    for bar in [3, 1, 2] {
        funnel_row(&app, "ABC", "2026-11-20", bar).await;
    }
    funnel_row(&app, "XYZ", "2026-11-20", 2).await;
    funnel_row(&app, "ABC", "2026-11-19", 7).await;
    let base = format!("/v1/accounts/{account}/selection-funnel");

    // Without session_date: the latest session only, oldest bar first, cursor-paged.
    let (status, first) = app.get(&format!("{base}?limit=2")).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(bars(&first), [("ABC".into(), 1), ("ABC".into(), 2)]);
    let row = &first["items"][1];
    assert_eq!(row["session_date"], "2026-11-20");
    assert_eq!(row["inputs"]["spread"], "0.0200");
    assert_eq!(row["pairs"][0]["code"], "RVOL_LOW");
    assert_eq!(row["run_id"], Value::Null);
    assert_eq!(row["environment"], "paper");
    let cursor = first["next_cursor"].as_str().expect("cursor").to_string();
    let (status, second) = app.get(&format!("{base}?limit=2&cursor={cursor}")).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(bars(&second), [("XYZ".into(), 2), ("ABC".into(), 3)]);
    assert_eq!(second["next_cursor"], Value::Null);
    // An older session is read by naming it.
    let (status, older) = app.get(&format!("{base}?session_date=2026-11-19")).await;
    assert_eq!(status, StatusCode::OK, "{older}");
    assert_eq!(bars(&older), [("ABC".into(), 7)]);

    // Filters: symbol, session date and an exclusive bar.
    let (status, filtered) = app
        .get(&format!(
            "{base}?symbol=ABC&session_date=2026-11-20&after=1"
        ))
        .await;
    assert_eq!(status, StatusCode::OK, "{filtered}");
    assert_eq!(bars(&filtered), [("ABC".into(), 2), ("ABC".into(), 3)]);

    // Bad input.
    for q in ["after=1", "limit=0", "cursor=nope", "after=390"] {
        let (status, body) = app.get(&format!("{base}?{q}")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{q}: {body}");
    }

    // Another tenant sees nothing: the account is not found.
    let other = second_tenant(&app.pool).await;
    let (status, body) = as_token(&app, &other.token, &base).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = as_token(
        &app,
        &other.token,
        &format!("/v1/accounts/{}/selection-funnel", other.ids.paper_account),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"], serde_json::json!([]));
    let (status, _) = app
        .get(&format!("/v1/accounts/{}/selection-funnel", Uuid::new_v4()))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn research_missed_opportunities_are_paged_newest_first(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let ids = &app.seeded.ids;
    let (run, _) = pending_on(&app, FixtureId::EarningsSession, "missed").await;
    for (minute, bid) in [(1, Some("50.01")), (3, None), (2, Some("50.00"))] {
        sqlx::query(
            "INSERT INTO desk.missed_opportunity (tenant_id, intent_id, run_id, decision_id,
                account_id, environment, symbol, code, entry_cap, max_slippage_bp, bid, ask,
                quote_at, refusals, at)
             VALUES ($1, $2, $3, $4, $5, 'paper', 'ABC', 'SKIPPED_PRICE', 50.02, 10, $6::numeric,
                50.10, '2026-12-03T15:00:00Z', 2, '2026-12-03T15:00:00Z'::timestamptz + make_interval(mins => $7))",
        )
        .bind(ids.tenant.as_uuid())
        .bind(Uuid::new_v4())
        .bind(run.as_uuid())
        .bind(Uuid::new_v4())
        .bind(ids.paper_account.as_uuid())
        .bind(bid)
        .bind(minute)
        .execute(&app.pool)
        .await
        .unwrap();
    }
    let base = format!("/v1/accounts/{}/missed-opportunities", ids.paper_account);
    let (status, first) = app.get(&format!("{base}?limit=2")).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let items = first["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["at"], "2026-12-03T15:03:00Z");
    assert_eq!(items[0]["bid"], Value::Null);
    assert_eq!(items[1]["at"], "2026-12-03T15:02:00Z");
    // Money and prices are Decimal strings.
    assert_eq!(items[1]["bid"], "50.00000000");
    assert_eq!(items[1]["entry_cap"], "50.02000000");
    assert_eq!(items[1]["max_slippage_bp"], "10.00000000");
    assert_eq!(items[1]["code"], "SKIPPED_PRICE");
    assert_eq!(items[1]["refusals"], 2);
    assert_eq!(items[1]["run_id"], run.to_string());
    let cursor = first["next_cursor"].as_str().expect("cursor").to_string();
    let (status, second) = app.get(&format!("{base}?limit=2&cursor={cursor}")).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    let items = second["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["at"], "2026-12-03T15:01:00Z");
    assert_eq!(second["next_cursor"], Value::Null);

    let (status, _) = app.get(&format!("{base}?cursor=nope")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let other = second_tenant(&app.pool).await;
    let (status, body) = as_token(&app, &other.token, &base).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}
