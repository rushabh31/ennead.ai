//! Overnight-paper design 3 and 10 (slice N-G): the API lock point. A live mandate never holds
//! overnight and an overnight version is never approved for live (403 `OVERNIGHT_NOT_PAPER`); on
//! a paper mandate the person's `policy.overnight_exposure` is kept and an overnight pin also
//! turns it on (owner decision 2026-12-03). Every request runs as `desk_api`.
use axum::http::{Method, StatusCode};
use desk_api::testkit::TestApp;
use serde_json::{json, Value};
use sqlx::PgPool;

/// An overnight version (`strategies/market/daily-reversal`, `session_rules.hold_overnight`).
const OVERNIGHT: &str = "daily-reversal@1";

fn input(strategy: &str) -> Value {
    json!({"name": "Overnight", "capital": "1000", "planned_loss": "20", "stress_limit": "50",
           "daily_loss": "80", "daily_model_budget": "2", "strategy": strategy,
           "authority": "auto_paper"})
}

async fn create(app: &TestApp, account: impl std::fmt::Display) -> Value {
    let (status, m) = app
        .post(
            &format!("/v1/accounts/{account}/mandates"),
            input("Range breakout"),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{m}");
    m
}

/// Pins `ids` on the mandate's current revision, as a bootstrap that pins every version does.
async fn pin(app: &TestApp, m: &Value, ids: &[&str]) {
    sqlx::query(
        "UPDATE desk.mandate_version SET strategy_version_ids = $2
          WHERE mandate_id = $1::uuid AND revision = $3",
    )
    .bind(m["mandate_id"].as_str().unwrap())
    .bind(ids.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    .bind(m["revision"].as_i64().unwrap() as i32)
    .execute(&app.pool)
    .await
    .expect("pin");
}

async fn patch(app: &TestApp, m: &Value, body: Value) -> (StatusCode, Value) {
    let path = format!("/v1/mandates/{}", m["mandate_id"].as_str().unwrap());
    let revision = format!("\"{}\"", m["revision"]);
    app.request(Method::PATCH, &path, Some(body), &[("if-match", &revision)])
        .await
}

fn refused(status: StatusCode, err: &Value) {
    assert_eq!(status, StatusCode::FORBIDDEN, "{err}");
    assert_eq!(err["code"], "FORBIDDEN", "{err}");
    assert_eq!(err["gate"], "OVERNIGHT_NOT_PAPER", "{err}");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_a_live_mandate_with_overnight_exposure_is_refused(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let m = create(&app, app.seeded.ids.live_account).await;
    assert_eq!(m["policy"]["overnight_exposure"], false);
    let mut body = input("Range breakout");
    body["policy"] = json!({"overnight_exposure": true});
    let (status, err) = patch(&app, &m, body.clone()).await;
    refused(status, &err);
    let path = format!("/v1/accounts/{}/mandates", app.seeded.ids.live_account);
    let (status, err) = app.post(&path, body, &[]).await;
    refused(status, &err);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_a_live_mandate_that_pins_an_overnight_version_is_refused(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let m = create(&app, app.seeded.ids.live_account).await;
    pin(&app, &m, &["range-breakout@2", OVERNIGHT]).await;
    // The label of the first pin keeps every pin, the overnight one included.
    let (status, err) = patch(&app, &m, input("Range breakout")).await;
    refused(status, &err);
    // Nothing was saved.
    let (_, again) = app
        .get(&format!(
            "/v1/mandates/{}",
            m["mandate_id"].as_str().unwrap()
        ))
        .await;
    assert_eq!(again["revision"], m["revision"]);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_a_paper_mandate_keeps_the_persons_overnight_choice(pool: PgPool) {
    // Owner decision 2026-12-03: on paper the submitted value is kept, OR'd with an overnight pin.
    let app = TestApp::new(pool).await;
    let m = create(&app, app.seeded.ids.paper_account).await;
    assert_eq!(m["policy"]["overnight_exposure"], false);
    let mut asked = input("Range breakout");
    asked["policy"] = json!({"overnight_exposure": true});
    let (status, on) = patch(&app, &m, asked).await;
    assert_eq!(status, StatusCode::OK, "{on}");
    assert_eq!(on["policy"]["overnight_exposure"], true);

    // Turned off by the person, with no overnight pin: off.
    let mut asked = input("Range breakout");
    asked["policy"] = json!({"overnight_exposure": false});
    let (status, off) = patch(&app, &on, asked).await;
    assert_eq!(status, StatusCode::OK, "{off}");
    assert_eq!(off["policy"]["overnight_exposure"], false);

    // An overnight pin turns it on whatever the request says.
    pin(&app, &off, &["range-breakout@2", OVERNIGHT]).await;
    let mut asked = input("Range breakout");
    asked["policy"] = json!({"overnight_exposure": false});
    let (status, pinned) = patch(&app, &off, asked).await;
    assert_eq!(status, StatusCode::OK, "{pinned}");
    assert_eq!(
        pinned["strategy_version_ids"],
        json!(["range-breakout@2", OVERNIGHT])
    );
    assert_eq!(pinned["policy"]["overnight_exposure"], true);

    // A save that sends no policy keeps the stored choice, after the pin is gone too.
    let (status, kept) = patch(&app, &pinned, input("Trend following")).await;
    assert_eq!(status, StatusCode::OK, "{kept}");
    assert_eq!(kept["strategy_version_ids"], json!(["trend-following@4"]));
    assert_eq!(kept["policy"]["overnight_exposure"], true);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_approving_an_overnight_version_for_live_is_refused(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (status, err) = app
        .post(
            &format!("/v1/strategy-versions/{OVERNIGHT}/approve"),
            json!({"confirm": format!("APPROVE {OVERNIGHT}"),
                   "content_digest": format!("sha256:{}", "0".repeat(64))}),
            &[("idempotency-key", "approve-overnight-1")],
        )
        .await;
    refused(status, &err);
    let approvals: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM desk.strategy_approval WHERE strategy_version_id = $1",
    )
    .bind(OVERNIGHT)
    .fetch_one(&app.pool)
    .await
    .expect("count");
    assert_eq!(approvals, 0);
}
