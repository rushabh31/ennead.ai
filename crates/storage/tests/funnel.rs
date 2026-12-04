//! S1 (plan 2026-12-04): the selection funnel archive. Every write and read runs as `desk_worker`.
use chrono::{DateTime, NaiveDate, Utc};
use domain::enums::Environment;
use rust_decimal_macros::dec;
use serde_json::json;
use sqlx::PgPool;
use storage::funnel::{self, codes_digest, FunnelRow};
use storage::market_runs::PairOutcome;
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::tx;

fn pair(version: &str, code: Option<&str>) -> PairOutcome {
    PairOutcome {
        strategy_version: version.into(),
        score_bp: code.is_none().then_some(dec!(4.5)),
        code: code.map(str::to_string),
    }
}

fn row(t: &SeededTenant, bar: i32, pairs: &[PairOutcome]) -> FunnelRow {
    let at: DateTime<Utc> = "2026-12-01T15:00:00Z".parse().unwrap();
    let reason = pairs.iter().find_map(|p| p.code.clone());
    FunnelRow {
        mandate_id: t.ids.mandate,
        account_id: t.ids.paper_account,
        environment: Environment::Paper,
        symbol: "AAPL".into(),
        session_date: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
        bar,
        scan_key: format!("scan:k:{bar}"),
        qualified: false,
        reason_code: reason.clone(),
        pairs: serde_json::to_value(pairs).unwrap(),
        inputs: json!({"spread_bp": "3.70"}),
        codes_digest: codes_digest(pairs, false, reason.as_deref()),
        run_id: None,
        as_of: at,
    }
}

async fn archive(worker: &PgPool, t: &SeededTenant, r: &FunnelRow) -> bool {
    let mut w = tx::scoped(worker, t.ids.tenant).await.unwrap();
    let wrote = funnel::archive(&mut w, r).await.unwrap();
    w.commit().await.unwrap();
    wrote
}

async fn rows(worker: &PgPool, t: &SeededTenant) -> Vec<(i32, serde_json::Value)> {
    let mut r = tx::scoped(worker, t.ids.tenant).await.unwrap();
    sqlx::query_as("SELECT bar, pairs FROM desk.selection_funnel ORDER BY bar")
        .fetch_all(&mut *r)
        .await
        .unwrap()
}

#[test]
fn funnel_digest_ignores_order_and_score_but_not_codes() {
    let a = [pair("b@1", Some("NO_MODEL_SUPPORT")), pair("a@1", None)];
    let b = [pair("a@1", None), pair("b@1", Some("NO_MODEL_SUPPORT"))];
    let d = codes_digest(&a, false, Some("NO_MODEL_SUPPORT"));
    assert!(d.starts_with("sha256:"));
    assert_eq!(d, codes_digest(&b, false, Some("NO_MODEL_SUPPORT")));
    assert_ne!(d, codes_digest(&a, true, Some("NO_MODEL_SUPPORT")));
    let c = [pair("a@1", None), pair("b@1", Some("SCORE_NOT_POSITIVE"))];
    assert_ne!(d, codes_digest(&c, false, Some("NO_MODEL_SUPPORT")));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn funnel_writes_only_a_changed_outcome(owner: PgPool) {
    let t = seeded(&owner).await;
    let worker = role_pool(&owner, "desk_worker").await;
    let no = [
        pair("range-breakout@3-market", Some("NO_MODEL_SUPPORT")),
        pair("trend-following@5-market", Some("signal_absent")),
    ];
    // A scan "no": one row carrying the pair codes.
    assert!(archive(&worker, &t, &row(&t, 29, &no)).await);
    let got = rows(&worker, &t).await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].1, serde_json::to_value(&no).unwrap());
    // The same outcome on the next bar: nothing.
    assert!(!archive(&worker, &t, &row(&t, 30, &no)).await);
    assert_eq!(rows(&worker, &t).await.len(), 1);
    // A changed code: a second row.
    let changed = [
        pair("range-breakout@3-market", Some("NO_MODEL_SUPPORT")),
        pair("trend-following@5-market", Some("NO_MODEL_SUPPORT")),
    ];
    assert!(archive(&worker, &t, &row(&t, 31, &changed)).await);
    // The same bar again (a repeated poll) never fails: it writes nothing.
    let mut again = row(&t, 31, &no);
    again.reason_code = Some("OTHER".into());
    again.codes_digest = codes_digest(&no, false, Some("OTHER"));
    assert!(!archive(&worker, &t, &again).await);
    assert_eq!(
        rows(&worker, &t)
            .await
            .iter()
            .map(|r| r.0)
            .collect::<Vec<_>>(),
        [29, 31]
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn funnel_rows_of_another_tenant_are_invisible_to_the_worker(owner: PgPool) {
    let a = seeded(&owner).await;
    let b = second_tenant(&owner).await;
    let worker = role_pool(&owner, "desk_worker").await;
    assert!(archive(&worker, &a, &row(&a, 29, &[pair("x@1", Some("C"))])).await);
    assert!(rows(&worker, &b).await.is_empty());
    assert_eq!(rows(&worker, &a).await.len(), 1);
    // Tenant b's own first row is not deduplicated against tenant a's.
    assert!(archive(&worker, &b, &row(&b, 29, &[pair("x@1", Some("C"))])).await);
    assert_eq!(rows(&worker, &b).await.len(), 1);
}
