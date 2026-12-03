//! Spec gate C: the account worker consumes the paper broker's trade-update stream and journals
//! executions of orders the desk never sent. Runs against the offline Alpaca mock; the periodic
//! sweep is set to one hour, so only the stream (and its reconnect backfill) can deliver anything.
#[path = "../../../crates/storage/tests/b1/support.rs"]
mod support;

use account_worker::WorkerConfig;
use brokers::testkit::alpaca::{update, MockAlpaca};
use domain::enums::GatewayKind;
use domain::error::ErrorCode;
use rust_decimal::Decimal;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::path::{Path, PathBuf};
use std::time::Duration;
use support::*;
use tokio_util::sync::CancellationToken;

fn repo(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name)
}

async fn eventually(w: &World, what: &str, sql: &str, want: i64) {
    let mut last = -1;
    for _ in 0..200 {
        last = w.count(sql).await;
        if last == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what}: wanted {want}, still {last}");
}

/// An order placed outside the desk, as the venue would list it.
fn manual_order(template: &Value, id: &str, client: &str, qty: i64) -> Value {
    let mut order = template.clone();
    order["id"] = json!(id);
    order["client_order_id"] = json!(client);
    order["qty"] = json!(qty.to_string());
    order["filled_qty"] = json!("0");
    order["status"] = json!("new");
    order["side"] = json!("buy");
    order
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_trade_update_stream_books_fills_external_trades_and_venue_cancels(owner: PgPool) {
    let w = world(owner).await;
    // Executions older than the account belong to its opening cash.
    sqlx::query("UPDATE desk.account SET created_at = '2026-11-01T00:00:00Z'")
        .execute(&w.owner)
        .await
        .unwrap();
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    for sql in [
        "UPDATE desk.workflow_run SET status = 'Accepted'",
        "UPDATE desk.run_clock SET paused = true",
        "UPDATE desk.order_intent SET gateway = 'alpaca_paper'",
        // The Alpaca worker only serves an account whose orders route to Alpaca.
        "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE broker = 'simulator'",
    ] {
        sqlx::query(sql).execute(&w.owner).await.unwrap();
    }
    // The operator's Alpaca paper setup, saved as the API's route saves it (V-6: the worker
    // names its paper account only on a set-up connection).
    {
        let api = storage::testkit::role_pool(&w.owner, "desk_api").await;
        let mut tx = storage::tx::scoped(&api, w.tenant()).await.unwrap();
        let alpaca: uuid::Uuid = sqlx::query_scalar(
            "SELECT connection_id FROM desk.broker_connection
              WHERE broker = 'alpaca' AND environment = 'paper'",
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let draft = storage::connections::ConnectionDraft {
            environment: "Paper".into(),
            alias: "Paper account".into(),
            credential_ref: "vault:broker/alpaca".into(),
            endpoint: "https://paper-api.alpaca.markets".into(),
        };
        storage::connections::save_draft(
            &mut tx,
            w.tenant(),
            domain::ids::ConnectionId::from_uuid(alpaca),
            &draft,
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    let venue = MockAlpaca::start().await;
    let state = tempfile::tempdir().unwrap();
    let database = w.owner.connect_options();
    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(account_worker::run(
        WorkerConfig {
            database_url: format!(
                "postgres://desk_worker:dev@localhost:5432/{}",
                database.get_database().unwrap()
            ),
            worker_id: "stream-worker".into(),
            gateway: GatewayKind::AlpacaPaper,
            sim_state_dir: state.path().to_path_buf(),
            fixtures_dir: repo("fixtures"),
            strategies_dir: repo("strategies"),
            alpaca: Some(venue.config()),
            reconcile_interval: Duration::from_secs(3600),
            sim_faults: sim::SimFaults::default(),
            decision_deadline: Duration::from_secs(345),
            live_trading: false,
        },
        shutdown.clone(),
    ));
    eventually(
        &w,
        "entry acknowledged",
        "SELECT count(*) FROM desk.order_intent WHERE kind = 'entry' AND state = 'acknowledged'",
        1,
    )
    .await;
    // The subscription follows the first pass.
    for _ in 0..200 {
        if venue.push.receiver_count() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(venue.push.receiver_count() > 0, "stream subscribed");
    tokio::time::sleep(Duration::from_millis(300)).await;

    // 1. A fill of a desk order arrives on the stream; a repeat changes nothing.
    let partial = venue.venue.lock().unwrap().fill(&entry.client, 16, "50.00");
    venue.send(&partial);
    venue.send(&partial);
    eventually(
        &w,
        "streamed fill",
        "SELECT count(*) FROM desk.execution",
        1,
    )
    .await;

    // 2. A manual trade is journalled, moves cash and holds new exposure for a disposition.
    let cash_before = w.cash().await;
    let manual = {
        let mut v = venue.venue.lock().unwrap();
        let template = v.order_by_client_id(&entry.client).clone();
        v.orders.push(manual_order(
            &template,
            "00000000-0000-4000-8000-00000000aaaa",
            "manual-1",
            3,
        ));
        v.fill("manual-1", 3, "40.00")
    };
    venue.send(&manual);
    venue.send(&manual);
    let journals = "SELECT count(*) FROM desk.journal_transaction WHERE kind = 'external_activity'";
    eventually(&w, "external journal", journals, 1).await;
    let postings: Vec<(String, Decimal)> = sqlx::query_as(
        "SELECT p.ledger_account, p.amount FROM desk.posting p
           JOIN desk.journal_transaction j USING (tenant_id, journal_id)
          WHERE j.kind = 'external_activity' ORDER BY p.line",
    )
    .fetch_all(&w.owner)
    .await
    .unwrap();
    assert_eq!(
        postings,
        [
            ("securities:external:KITE".to_string(), dec("120.00")),
            ("cash:broker:trade_date".to_string(), dec("-120.00")),
        ]
    );
    let cash_after = w.cash().await;
    assert_eq!(
        cash_before.0 + cash_before.1 - cash_after.0 - cash_after.1,
        dec("120.00")
    );
    assert!(w
        .open_breaks()
        .await
        .contains(&("external_activity".into(), "critical".into())));
    let report = account_worker::reconcile::sweep(&w.pool, w.tenant(), w.account())
        .await
        .unwrap();
    assert_eq!(report.cash_ledger, report.cash_account, "{report:?}");

    // 3. Executions reported while the stream is down are backfilled once.
    venue.drop_streams();
    {
        let mut v = venue.venue.lock().unwrap();
        let template = v.order_by_client_id(&entry.client).clone();
        v.orders.push(manual_order(
            &template,
            "00000000-0000-4000-8000-00000000bbbb",
            "manual-2",
            2,
        ));
        v.fill("manual-2", 2, "41.00");
    }
    eventually(&w, "backfilled journal", journals, 2).await;

    // 4. The venue cancels the working entry on its own.
    for _ in 0..200 {
        if venue.push.receiver_count() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let canceled = {
        let mut v = venue.venue.lock().unwrap();
        let order = v.order_by_client_id(&entry.client);
        order["status"] = json!("canceled");
        update("canceled", order)
    };
    venue.send(&canceled);
    eventually(
        &w,
        "venue-side cancel",
        "SELECT count(*) FROM desk.order_intent WHERE kind = 'entry' AND state = 'canceled'
            AND filled_qty = 16",
        1,
    )
    .await;
    eventually(
        &w,
        "reservation released",
        "SELECT count(*) FROM desk.risk_reservation WHERE state = 'released' AND remaining_usd = 0",
        1,
    )
    .await;
    assert_eq!(w.count(journals).await, 2);
    assert_eq!(w.count("SELECT count(*) FROM desk.execution").await, 1);
    // End flat: a user flatten of the 16 protected shares, filled at the venue.
    let api = storage::testkit::role_pool(&w.owner, "desk_api").await;
    // The worker may still be replacing the protective stop after the cancel, so the plan can move
    // between preview and execute; the API then answers Conflict ("Preview the flatten again"), and
    // a person would re-preview. Each attempt uses its own idempotency key.
    for attempt in 1.. {
        let plan = storage::orders::preview_flatten(&api, w.tenant(), w.account(), None)
            .await
            .unwrap();
        let res = storage::orders::execute_flatten_gated(
            &api,
            &storage::decisions::PrincipalCtx {
                tenant: w.tenant(),
                user: Some(w.seed.ids.user),
            },
            w.account(),
            &plan.plan_digest,
            "end of the proof",
            &format!("stream-flatten-{attempt:04}"),
            (false, chrono::Utc::now()),
        )
        .await;
        match res {
            Ok(_) => break,
            Err(storage::StorageError::Api(e)) if e.code == ErrorCode::Conflict && attempt < 20 => {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            Err(e) => panic!("flatten attempt {attempt}: {e:?}"),
        }
    }
    eventually(
        &w,
        "flatten sent",
        "SELECT count(*) FROM desk.order_intent WHERE kind = 'flatten' AND state = 'acknowledged'",
        1,
    )
    .await;
    let flatten = w
        .text("SELECT client_order_id FROM desk.order_intent WHERE kind = 'flatten'")
        .await;
    let qty = w
        .count("SELECT quantity::bigint FROM desk.order_intent WHERE kind = 'flatten'")
        .await;
    let message = venue.venue.lock().unwrap().fill(&flatten, qty, "41.00");
    venue.send(&message);
    eventually(
        &w,
        "position closed",
        "SELECT count(*) FROM desk.position_episode WHERE state <> 'closed'",
        0,
    )
    .await;
    // Nothing the desk sent is left working at the venue (cancels settle a little late).
    let desk_orders = |v: &MockAlpaca| {
        v.open_orders()
            .into_iter()
            .filter(|o| {
                !o["client_order_id"]
                    .as_str()
                    .unwrap_or("")
                    .starts_with("manual-")
            })
            .collect::<Vec<_>>()
    };
    for _ in 0..400 {
        if desk_orders(&venue).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(desk_orders(&venue).is_empty(), "{:?}", venue.open_orders());

    shutdown.cancel();
    worker.await.unwrap().unwrap();
}

/// A replaced writer can neither renew its lease nor take over silently.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn only_the_current_writer_renews_its_lease(owner: PgPool) {
    let w = world(owner).await;
    let (pool, tenant, account) = (&w.pool, w.tenant(), w.account());
    let expire = "UPDATE desk.account_writer_lease SET lease_expires_at = now() - interval '1 h'";
    let live = "SELECT count(*) FROM desk.account_writer_lease
                 WHERE lease_expires_at > clock_timestamp() + interval '20 s'";
    let old = account_worker::lease::acquire(pool, tenant, account, World::ENV, "old")
        .await
        .unwrap();
    sqlx::query(expire).execute(&w.owner).await.unwrap();
    account_worker::lease::renew(pool, tenant, account, World::ENV, old, "old")
        .await
        .unwrap();
    assert_eq!(w.count(live).await, 1);

    // A live lease cannot be taken over; the next writer gets it once it has lapsed.
    let busy = account_worker::lease::acquire(pool, tenant, account, World::ENV, "new").await;
    assert!(
        matches!(busy, Err(storage::StorageError::Conflict(_))),
        "{busy:?}"
    );
    sqlx::query(expire).execute(&w.owner).await.unwrap();
    let new = account_worker::lease::acquire(pool, tenant, account, World::ENV, "new")
        .await
        .unwrap();
    sqlx::query(expire).execute(&w.owner).await.unwrap();
    for (epoch, worker) in [(old, "old"), (new, "old"), (old, "new")] {
        let refused =
            account_worker::lease::renew(pool, tenant, account, World::ENV, epoch, worker).await;
        assert!(
            matches!(refused, Err(storage::StorageError::Fenced)),
            "{epoch} {worker}: {refused:?}"
        );
    }
    assert_eq!(w.count(live).await, 0);
}

/// The running worker keeps the lease of an idle account alive, also after a restart.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_idle_account_keeps_a_live_lease(owner: PgPool) {
    let w = world(owner).await;
    // A lease left behind by an earlier process, long expired, and no work at all.
    account_worker::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "gone")
        .await
        .unwrap();
    let expire = "UPDATE desk.account_writer_lease SET lease_expires_at = now() - interval '1 h'";
    sqlx::query(expire).execute(&w.owner).await.unwrap();
    let state = tempfile::tempdir().unwrap();
    let database = w.owner.connect_options();
    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(account_worker::run(
        WorkerConfig {
            database_url: format!(
                "postgres://desk_worker:dev@localhost:5432/{}",
                database.get_database().unwrap()
            ),
            worker_id: "fresh-worker".into(),
            gateway: GatewayKind::Simulator,
            sim_state_dir: state.path().to_path_buf(),
            fixtures_dir: repo("fixtures"),
            strategies_dir: repo("strategies"),
            alpaca: None,
            reconcile_interval: Duration::from_secs(3600),
            sim_faults: sim::SimFaults::default(),
            decision_deadline: Duration::from_secs(345),
            live_trading: false,
        },
        shutdown.clone(),
    ));
    let live = "SELECT count(*) FROM desk.account_writer_lease
                 WHERE owner_id = 'fresh-worker' AND lease_expires_at > clock_timestamp()";
    eventually(&w, "taken over", live, 1).await;
    // Expire it again: only the periodic renewal can bring it back.
    sqlx::query(expire).execute(&w.owner).await.unwrap();
    tokio::time::sleep(Duration::from_secs(11)).await;
    eventually(&w, "renewed", live, 1).await;
    shutdown.cancel();
    worker.await.unwrap().unwrap();
}
