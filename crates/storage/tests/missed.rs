//! S3 (plan 2026-12-04): the missed-opportunity ledger. An entry held at send time stays queued;
//! when its wall-clock intent expiry passes unsent, exactly one `desk.missed_opportunity` row and
//! one `entry.skipped` event record it. Vector: `rust-design.json#skipped_price`.
#[path = "b1/support.rs"]
mod support;

use domain::enums::MissedCode;
use sqlx::PgPool;
use storage::dispatch::{ClaimedIntent, Recheck};
use support::*;

fn vector() -> serde_json::Value {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../contracts/test-vectors/rust-design.json"),
    )
    .expect("vector");
    serde_json::from_str::<serde_json::Value>(&text).expect("json")["skipped_price"].clone()
}

fn vdec(v: &serde_json::Value, k: &str) -> rust_decimal::Decimal {
    dec(v[k].as_str().expect(k))
}

async fn claim(w: &World, epoch: i64) -> Option<ClaimedIntent> {
    storage::dispatch::claim_next(&w.pool, w.tenant(), w.account(), "w1", epoch)
        .await
        .expect("claim")
}

async fn expire(w: &World) {
    sqlx::query("UPDATE desk.order_intent SET expires_at = clock_timestamp() - interval '1 s'")
        .execute(&w.owner)
        .await
        .expect("expire");
}

/// Held `n` times with `status`, then (when `expire_it`) disposed of by the recheck.
async fn held(w: &World, status: &str, n: usize) -> (Run, i64) {
    let epoch = storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1")
        .await
        .expect("lease");
    let run = w.run(3001, 11, "approved").await;
    w.entry(&run).await;
    for _ in 0..n {
        let c = claim(w, epoch).await.expect("claim");
        storage::dispatch::refuse_locally(&w.pool, w.tenant(), &c, status)
            .await
            .expect("refuse");
    }
    (run, epoch)
}

async fn dispose(w: &World, epoch: i64) -> Recheck {
    let c = claim(w, epoch).await.expect("claimed to be disposed of");
    storage::dispatch::recheck(&w.pool, w.tenant(), &c)
        .await
        .expect("recheck")
}

async fn rows(w: &World) -> Vec<storage::missed::MissedRow> {
    let mut tx = storage::tx::scoped(&w.pool, w.tenant()).await.expect("tx");
    let rows = storage::missed::list(&mut tx, w.account())
        .await
        .expect("list");
    tx.commit().await.expect("commit");
    rows
}

#[test]
fn missed_vector_quote_is_refused_as_slippage() {
    let v = vector();
    let refusal = storage::dispatch::entry_quote_refusal(
        Some((vdec(&v, "bid"), vdec(&v, "ask"))),
        true,
        vdec(&v, "limit"),
        vdec(&v, "stop_trigger"),
        vdec(&v, "max_slippage_bp"),
    );
    assert_eq!(refusal, v["expect"]["local_status"].as_str());
    assert_eq!(
        storage::dispatch::missed_code(refusal).as_str(),
        v["expect"]["code"].as_str().unwrap()
    );
}

#[test]
fn missed_codes_map_only_three_statuses() {
    use storage::dispatch::missed_code;
    assert_eq!(
        missed_code(Some("local:slippage_exceeded")),
        MissedCode::SkippedPrice
    );
    assert_eq!(
        missed_code(Some("local:bid_at_or_below_stop")),
        MissedCode::BidAtStop
    );
    assert_eq!(
        missed_code(Some("local:stale_market_data")),
        MissedCode::StaleData
    );
    assert_eq!(missed_code(Some("local:held")), MissedCode::EntryExpired);
    assert_eq!(
        missed_code(Some("local:no_decision")),
        MissedCode::EntryExpired
    );
    assert_eq!(missed_code(None), MissedCode::EntryExpired);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn missed_skipped_price_writes_one_row_and_one_event(owner: PgPool) {
    let w = world(owner).await;
    let v = vector();
    let status = v["expect"]["local_status"].as_str().unwrap();
    let (run, epoch) = held(&w, status, 3).await;
    // Nothing was sent on any attempt, and the entry is still queued while it lives.
    assert_eq!(
        w.count(
            "SELECT count(*) FROM desk.dispatch_attempt
              WHERE outcome <> 'rejected' OR native_status NOT LIKE 'local:%'"
        )
        .await,
        0
    );
    assert!(rows(&w).await.is_empty());
    expire(&w).await;
    assert_eq!(dispose(&w, epoch).await, Recheck::Expired);
    let missed = rows(&w).await;
    assert_eq!(missed.len(), 1);
    let m = &missed[0];
    assert_eq!(m.code, MissedCode::SkippedPrice);
    assert_eq!(m.refusals, 3);
    assert_eq!(m.run_id, run.id);
    assert_eq!(m.entry_cap, dec("50.05"), "the decision's limit price");
    assert_eq!(m.symbol, "KITE");
    assert_eq!(w.events(&run, "entry.skipped").await, 1);
    assert_eq!(
        w.text(
            "SELECT payload->>'code' || ':' || (payload->>'refusals') FROM desk.trace_event
              WHERE event_type = 'entry.skipped'"
        )
        .await,
        "SKIPPED_PRICE:3"
    );
    // Reservation released, no exposure, nothing left to claim.
    assert_eq!(
        w.text("SELECT state FROM desk.risk_reservation").await,
        "released"
    );
    assert_eq!(w.cash().await.1, dec("0"));
    assert!(claim(&w, epoch).await.is_none());
    assert_eq!(w.events(&run, "entry.skipped").await, 1);
    assert_eq!(
        w.count("SELECT count(*) FROM desk.missed_opportunity")
            .await,
        1
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn missed_nothing_when_the_ask_comes_back(owner: PgPool) {
    let w = world(owner).await;
    let (run, epoch) = held(&w, "local:slippage_exceeded", 2).await;
    assert_eq!(dispose(&w, epoch).await, Recheck::Proceed);
    assert!(rows(&w).await.is_empty());
    assert_eq!(w.events(&run, "entry.skipped").await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn missed_expiry_without_quote_refusal_is_entry_expired(owner: PgPool) {
    let w = world(owner).await;
    let (run, epoch) = held(&w, "local:held", 1).await;
    expire(&w).await;
    assert_eq!(dispose(&w, epoch).await, Recheck::Expired);
    let missed = rows(&w).await;
    assert_eq!(missed.len(), 1);
    assert_eq!(missed[0].code, MissedCode::EntryExpired);
    assert_eq!(missed[0].refusals, 1);
    assert_eq!(w.events(&run, "entry.skipped").await, 1);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn missed_expiry_never_held_is_entry_expired(owner: PgPool) {
    let w = world(owner).await;
    let (_run, epoch) = held(&w, "local:held", 0).await;
    expire(&w).await;
    assert_eq!(dispose(&w, epoch).await, Recheck::Expired);
    let missed = rows(&w).await;
    assert_eq!(missed.len(), 1);
    assert_eq!(missed[0].code, MissedCode::EntryExpired);
    assert_eq!(missed[0].refusals, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn missed_revoked_entry_writes_nothing(owner: PgPool) {
    let w = world(owner).await;
    let (run, epoch) = held(&w, "local:slippage_exceeded", 1).await;
    sqlx::query("UPDATE desk.mandate SET active_revision = NULL")
        .execute(&w.owner)
        .await
        .unwrap();
    assert_eq!(dispose(&w, epoch).await, Recheck::Revoked);
    assert!(rows(&w).await.is_empty());
    assert_eq!(w.events(&run, "entry.skipped").await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn missed_rows_of_another_tenant_are_invisible(owner: PgPool) {
    let w = world(owner).await;
    let (_run, epoch) = held(&w, "local:slippage_exceeded", 1).await;
    expire(&w).await;
    dispose(&w, epoch).await;
    let other = domain::ids::TenantId::new_v4();
    let mut tx = storage::tx::scoped(&w.pool, other).await.expect("tx");
    let seen = storage::missed::list(&mut tx, w.account())
        .await
        .expect("list");
    assert!(seen.is_empty());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn missed_code_comes_from_the_last_quote_refusal_not_a_later_hold(owner: PgPool) {
    let w = world(owner).await;
    let (run, epoch) = held(&w, "local:slippage_exceeded", 50).await;
    let c = claim(&w, epoch).await.expect("claim");
    storage::dispatch::refuse_locally(&w.pool, w.tenant(), &c, "local:held")
        .await
        .expect("refuse");
    expire(&w).await;
    assert_eq!(dispose(&w, epoch).await, Recheck::Expired);
    let missed = rows(&w).await;
    assert_eq!(missed.len(), 1);
    assert_eq!(missed[0].code, MissedCode::SkippedPrice);
    assert_eq!(missed[0].refusals, 51);
    assert_eq!(w.events(&run, "entry.skipped").await, 1);
}
