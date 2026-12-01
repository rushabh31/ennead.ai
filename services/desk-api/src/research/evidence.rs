//! Ennead_8 `getRunEvidence` through the router (A §4.4), as `desk_api`.
use crate::testkit::TestApp;
use crate::trading::plan_options::pending_on;
use axum::http::{Method, StatusCode};
use domain::enums::FixtureId;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::BTreeMap;

fn cards(body: &Value) -> &Vec<Value> {
    body["cards"].as_array().expect("cards")
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn research_evidence_shows_only_pinned_news_with_stable_numbers(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (run, _) = pending_on(&app, FixtureId::EarningsSession, "evidence").await;
    let (status, late) = app.get(&format!("/v1/runs/{run}/evidence?bar=23")).await;
    assert_eq!(status, StatusCode::OK, "{late}");
    assert_eq!(late["run_id"], run.to_string());
    assert_eq!(late["run_source"], "fixture");
    assert_eq!(late["as_of_bar"], 23);
    let news: BTreeMap<String, &Value> = cards(&late)
        .iter()
        .filter(|c| c["type"] == "News")
        .map(|c| (c["ref"].as_str().unwrap().to_string(), c))
        .collect();
    // The snapshot pins these four; the later correction E-14@2 is never shown.
    assert_eq!(
        news.keys().map(String::as_str).collect::<Vec<_>>(),
        ["E-14@1", "E-14S1@1", "E-14S2@1", "E-90@1"]
    );
    assert_eq!(news["E-90@1"]["untrusted"], true);
    assert_eq!(news["E-90@1"]["verification"], "commentary");
    assert_eq!(news["E-14@1"]["verification"], "synthetic_issuer_release");
    assert_eq!(news["E-14S1@1"]["verification"], "syndication");
    assert_eq!(late["independent_events"], 1);

    // An earlier bar filters cards but never renumbers them.
    let numbers: BTreeMap<String, Value> = cards(&late)
        .iter()
        .map(|c| (c["ref"].as_str().unwrap().to_string(), c["number"].clone()))
        .collect();
    let (status, early) = app.get(&format!("/v1/runs/{run}/evidence?bar=0")).await;
    assert_eq!(status, StatusCode::OK, "{early}");
    assert_eq!(early["as_of_bar"], 0);
    assert!(cards(&early).len() <= cards(&late).len());
    for c in cards(&early) {
        assert!(c["bar"].as_u64().unwrap() == 0, "{c}");
        assert_eq!(numbers[c["ref"].as_str().unwrap()], c["number"], "{c}");
    }
    // Without `bar`: the run clock bar.
    let (status, now) = app.get(&format!("/v1/runs/{run}/evidence")).await;
    assert_eq!(status, StatusCode::OK, "{now}");
    assert!(now["as_of_bar"].is_u64());

    // The other book's run is not found; so is an unknown run.
    let (status, _) = app
        .get(&format!("/v1/runs/{run}/evidence?environment=live"))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = app
        .get("/v1/runs/00000000-0000-4000-8000-00000000dead/evidence")
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Human-only (A §5.6): the service token is 401; a session without trace:read is 403.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn research_evidence_is_for_a_signed_in_person(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (run, _) = pending_on(&app, FixtureId::EarningsSession, "evidence-human").await;
    let path = format!("/v1/runs/{run}/evidence");
    let service = format!("Bearer {}", app.service_token);
    let tenant = app.seeded.ids.tenant.to_string();
    let (status, _) = app
        .request(
            Method::GET,
            &path,
            None,
            &[
                ("authorization", service.as_str()),
                ("x-desk-tenant", tenant.as_str()),
            ],
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let ids = &app.seeded.ids;
    let token =
        storage::seed::issue_session(&app.pool, ids.tenant, ids.user, &["research:read"], 1)
            .await
            .unwrap();
    let auth = format!("Bearer {token}");
    let (status, out) = app
        .request(
            Method::GET,
            &path,
            None,
            &[("authorization", auth.as_str())],
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{out}");
}
