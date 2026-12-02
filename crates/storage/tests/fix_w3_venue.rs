//! W3-VENUE: the shared-venue comparison goes forward through the symbol map (R-A 2), the paper
//! account's short-sale warning (R-A 10), the shutdown cancel of entries on paper, a fee
//! activity's own time, and halted quotes (R-E 9).
#[path = "b1/support.rs"]
mod support;

use brokers::BrokerFeeCorrection;
use chrono::{DateTime, Utc};
use domain::enums::Environment;
use market::source::MarketQuote;
use market::Universe;
use sqlx::PgPool;
use std::collections::BTreeMap;
use storage::booking;
use storage::market_data as md;
use storage::reconcile::{
    compare_shared_venue, compare_shared_venue_mapped, note_paper_shorting, SharedVenueReading,
    PAPER_SHORTING_REF,
};
use storage::testkit::role_pool;
use support::*;

fn reading(positions: &[(&str, i64)]) -> SharedVenueReading {
    SharedVenueReading {
        cash: dec("1000.00"),
        positions: positions.iter().map(|(s, q)| ((*s).into(), *q)).collect(),
        open_orders: vec![],
    }
}

async fn map_kite_to_aapl(w: &World) {
    let mapped = sqlx::query(
        "UPDATE desk.broker_connection
            SET config = '{\"symbol_map\": {\"SYN:KITE\": \"AAPL\"}}'::jsonb
          WHERE account_id = $1 AND environment = 'paper' AND broker = 'alpaca'",
    )
    .bind(w.account().as_uuid())
    .execute(&w.owner)
    .await
    .expect("connection")
    .rows_affected();
    assert!(mapped >= 1, "the seed has an Alpaca paper connection");
}

/// What `dispatch::venue_short` (the source of the sell cap and the stop target) reads for an
/// instrument: the pending difference and the baseline offset.
async fn compared(w: &World, instrument: &str) -> (Option<String>, Option<String>) {
    sqlx::query_as(
        "SELECT (pending->'positions'->$1)::text, position_baseline->$1->>'offset'
           FROM desk.venue_comparison",
    )
    .bind(instrument)
    .fetch_one(&w.owner)
    .await
    .expect("comparison")
}

async fn position_breaks(w: &World) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT details->>'ref' FROM desk.reconciliation_break
          WHERE status = 'open' AND kind = 'position_mismatch' ORDER BY 1",
    )
    .fetch_all(&w.owner)
    .await
    .expect("breaks")
}

/// The desk bought 16 SYN:KITE on the shared venue.
async fn holds_kite(w: &World) {
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    let fill = brokers::BrokerFill {
        execution_id: "x-kite-1".into(),
        client_order_id: Some(entry.client.clone()),
        side: execution::Side::Buy,
        qty: 16,
        price: dec("50.00"),
        fee: dec("0"),
        venue_time: at(12),
        raw_digest: "sha256:raw".into(),
        symbol: None,
    };
    let booked = booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, &fill, None)
        .await
        .expect("book");
    assert_eq!(booked, booking::BookOutcome::Booked);
}

/// R-A 2, the case of the task: SYN:KITE maps to AAPL, the desk holds plain AAPL, and a worker
/// that has just restarted reports the venue position under the venue's symbol. AAPL compares
/// with its own shares; SYN:KITE (worked by the desk, nothing held) sees none of them; no break,
/// so nothing caps the sells and stops of the AAPL position.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_plain_position_in_a_mapped_ticker_compares_under_the_venue_symbol(owner: PgPool) {
    let w = world(owner).await;
    map_kite_to_aapl(&w).await;
    // The desk works SYN:KITE (an entry that went out) and holds 10 plain AAPL.
    let run = w.run(2001, 11, "approved").await;
    w.entry(&run).await;
    let epoch = storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1")
        .await
        .expect("lease");
    storage::dispatch::claim_next(&w.pool, w.tenant(), w.account(), "w1", epoch)
        .await
        .expect("claim")
        .expect("the entry");
    sqlx::query(
        "INSERT INTO desk.lot (tenant_id, lot_id, account_id, environment, mandate_id,
           instrument_id, open_execution_id, opened_at, quantity_initial, quantity_open,
           unit_cost_usd)
         VALUES ($1, gen_random_uuid(), $2, 'paper', $3, 'AAPL', 'x-aapl-1', now(), 10, 10, 190)",
    )
    .bind(w.tenant().as_uuid())
    .bind(w.account().as_uuid())
    .bind(w.seed.ids.mandate.as_uuid())
    .execute(&w.owner)
    .await
    .expect("lot");
    for _ in 0..3 {
        assert!(
            compare_shared_venue(&w.pool, w.tenant(), w.account(), &reading(&[("AAPL", 10)]))
                .await
                .expect("compare")
        );
    }
    assert!(position_breaks(&w).await.is_empty());
    // Venue quantity = desk quantity for AAPL (offset 0) and 0 for SYN:KITE (offset 0): nothing
    // pending, so `venue_short` is `None` and the sell cap is the shares held.
    assert_eq!(compared(&w, "AAPL").await, (None, Some("0".into())));
    assert_eq!(compared(&w, "SYN:KITE").await, (None, Some("0".into())));
    // The venue losing AAPL shares is still seen, on AAPL only.
    for _ in 0..2 {
        compare_shared_venue(&w.pool, w.tenant(), w.account(), &reading(&[("AAPL", 6)]))
            .await
            .expect("compare");
    }
    assert_eq!(position_breaks(&w).await, vec!["venue:shared:AAPL"]);
}

/// R-A 2: a mapped instrument is compared with the venue symbol it maps to, whether the map is
/// the connection's or only the one the worker's adapter was configured with.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_mapped_instrument_compares_with_its_venue_symbol(owner: PgPool) {
    let w = world(owner).await;
    holds_kite(&w).await;
    let sent_under: BTreeMap<String, String> =
        [("SYN:KITE".to_string(), "AAPL".to_string())].into();
    let compare = |positions: Vec<(&'static str, i64)>| {
        let (w, sent_under) = (&w, &sent_under);
        async move {
            compare_shared_venue_mapped(
                &w.pool,
                w.tenant(),
                w.account(),
                &reading(&positions),
                &[],
                sent_under,
            )
            .await
            .expect("compare")
        }
    };
    // The worker's own map only: another ticker's shares are not SYN:KITE's.
    for _ in 0..3 {
        assert!(compare(vec![("AAPL", 16), ("KITE", 500)]).await);
    }
    assert_eq!(compared(&w, "SYN:KITE").await, (None, Some("0".into())));
    for _ in 0..2 {
        assert!(!compare(vec![("AAPL", 10), ("KITE", 500)]).await);
    }
    assert_eq!(position_breaks(&w).await, vec!["venue:shared:SYN:KITE"]);
    assert!(compare(vec![("AAPL", 16)]).await);
    assert!(position_breaks(&w).await.is_empty());
    // The connection's map is changed while the worker runs: the shares are still where the
    // adapter sent the orders, so the worker's map wins and nothing is flagged.
    sqlx::query(
        "UPDATE desk.broker_connection
            SET config = '{\"symbol_map\": {\"SYN:KITE\": \"MSFT\"}}'::jsonb
          WHERE environment = 'paper' AND broker = 'alpaca'",
    )
    .execute(&w.owner)
    .await
    .expect("connection");
    for _ in 0..3 {
        assert!(compare(vec![("AAPL", 16)]).await);
    }
    assert!(position_breaks(&w).await.is_empty());
    assert_eq!(compared(&w, "SYN:KITE").await, (None, Some("0".into())));
    // The connection's map alone does the same.
    map_kite_to_aapl(&w).await;
    assert!(
        compare_shared_venue(&w.pool, w.tenant(), w.account(), &reading(&[("AAPL", 16)]))
            .await
            .expect("compare")
    );
    assert!(position_breaks(&w).await.is_empty());
}

/// R-A 10: a paper account that would accept a short sale keeps a warning open; it is never
/// critical, the sweep stays balanced, and it resolves when the account refuses shorts again.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_paper_account_that_allows_shorts_is_a_warning_until_it_refuses_them(owner: PgPool) {
    let w = world(owner).await;
    let note = |no_shorting| note_paper_shorting(&w.pool, w.tenant(), w.account(), no_shorting);
    assert!(!note(None).await.expect("unread"));
    assert!(!note(Some(true)).await.expect("refuses shorts"));
    assert!(w.open_breaks().await.is_empty());
    assert!(note(Some(false)).await.expect("allows shorts"));
    assert!(!note(Some(false)).await.expect("once"));
    assert_eq!(
        w.open_breaks().await,
        vec![("external_activity".into(), "warning".into())]
    );
    let reference: String =
        sqlx::query_scalar("SELECT details->>'ref' FROM desk.reconciliation_break")
            .fetch_one(&w.owner)
            .await
            .expect("ref");
    assert_eq!(reference, PAPER_SHORTING_REF);
    // Not blocking: the books are balanced and the venue comparison leaves the warning alone.
    let report = storage::reconcile::sweep(&w.pool, w.tenant(), w.account())
        .await
        .expect("sweep");
    assert!(report.balanced, "{report:?}");
    for _ in 0..2 {
        assert!(
            compare_shared_venue(&w.pool, w.tenant(), w.account(), &reading(&[]))
                .await
                .expect("compare")
        );
    }
    assert_eq!(w.open_breaks().await.len(), 1);
    // Unread changes nothing; refusing shorts again resolves it.
    assert!(!note(None).await.expect("unread"));
    assert_eq!(w.open_breaks().await.len(), 1);
    assert!(!note(Some(true)).await.expect("refuses shorts"));
    assert!(w.open_breaks().await.is_empty());
}

/// The shutdown cancel on paper: a stopping worker queues `cancel.requested` for the entries of
/// the account in the given environment, with a neutral reason. Nothing of another environment.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_stopping_worker_queues_the_cancel_of_paper_entries(owner: PgPool) {
    let w = world(owner).await;
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    let stopping = |env| {
        storage::live_access::withdraw_entries_worker_stopping(
            &w.pool,
            w.tenant(),
            w.account(),
            env,
        )
    };
    assert_eq!(stopping(Environment::Live).await.expect("live"), 0);
    assert_eq!(
        w.text("SELECT state FROM desk.order_intent").await,
        "ready",
        "a paper entry is not a live entry"
    );
    assert_eq!(stopping(Environment::Paper).await.expect("paper"), 1);
    assert_eq!(
        w.text("SELECT state FROM desk.order_intent").await,
        "cancel_pending"
    );
    let queued: (String, uuid::Uuid) = sqlx::query_as(
        "SELECT environment::text, intent_id FROM desk.outbox
          WHERE event_type = 'cancel.requested' AND published_at IS NULL",
    )
    .fetch_one(&w.owner)
    .await
    .expect("outbox");
    assert_eq!(queued, ("paper".to_string(), entry.id.as_uuid()));
    assert_eq!(storage::live_access::WORKER_STOPPING, "worker stopping");
    assert_eq!(
        w.count(
            "SELECT count(*) FROM desk.trace_event
              WHERE payload->>'reason' = 'worker stopping'"
        )
        .await,
        1
    );
    assert_eq!(stopping(Environment::Paper).await.expect("again"), 0);
}

/// A fee activity's own `transaction_time` dates it on the opening day, before the stamp in its
/// id is read.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_fee_is_dated_by_its_transaction_time_when_the_venue_sends_one(owner: PgPool) {
    let w = world(owner).await;
    // Opened at 12:00 UTC on 2026-11-01 = 07:00 in New York.
    sqlx::query("UPDATE desk.account SET created_at = '2026-11-01T12:00:00Z'")
        .execute(&w.owner)
        .await
        .expect("opened");
    let epoch = storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "a")
        .await
        .expect("lease");
    let note = |id: &str, at: Option<&str>| {
        let c = BrokerFeeCorrection {
            fee: dec("0.03"),
            correction_id: Some(id.into()),
            transaction_time: at.map(|t| t.parse::<DateTime<Utc>>().expect("time")),
            ..BrokerFeeCorrection::default()
        };
        let w = &w;
        async move {
            booking::note_unattributed_fee_fenced(
                &w.pool,
                w.tenant(),
                w.account(),
                World::ENV,
                &c,
                epoch,
            )
            .await
            .expect("note")
        }
    };
    let before = w.cash().await.0;
    let journals = || {
        w.count("SELECT count(*) FROM desk.journal_transaction WHERE source_key LIKE 'venue_fee:%'")
    };
    // The id stamp alone (06:00 New York) is before the opening: not booked.
    note(
        "20261101060000000::00000000-0000-4000-8000-000000000001",
        None,
    )
    .await;
    assert_eq!((w.cash().await.0, journals().await), (before, 0));
    // The same stamp, but the venue says 15:00 UTC, after the opening: booked.
    note(
        "20261101060000000::00000000-0000-4000-8000-000000000002",
        Some("2026-11-01T15:00:00Z"),
    )
    .await;
    assert_eq!(
        (w.cash().await.0, journals().await),
        (before - dec("0.03"), 1)
    );
    // And the other way: stamped after the opening, but the venue says before it.
    note(
        "20261101100000000::00000000-0000-4000-8000-000000000003",
        Some("2026-11-01T11:00:00Z"),
    )
    .await;
    assert_eq!(
        (w.cash().await.0, journals().await),
        (before - dec("0.03"), 1)
    );
}

fn quote(symbol: &str, ts: DateTime<Utc>) -> MarketQuote {
    MarketQuote {
        symbol: symbol.into(),
        bid: dec("189.30"),
        ask: dec("189.37"),
        bid_size: dec("1"),
        ask_size: dec("3"),
        venue_ts: ts,
        received_at: ts,
        feed: "iex".into(),
    }
}

fn codes(symbol: &str, ts: DateTime<Utc>, codes: &[&str]) -> md::QuoteConditions {
    md::QuoteConditions {
        symbol: symbol.into(),
        venue_ts: ts,
        codes: codes.iter().map(|c| c.to_string()).collect(),
    }
}

#[test]
fn only_halt_and_pause_conditions_make_a_quote_not_executable() {
    let now: DateTime<Utc> = "2026-12-01T15:00:00Z".parse().expect("time");
    let q = quote("AAPL", now);
    assert!(md::quote_executable(&q, &[]));
    assert!(md::quote_executable(&q, &[codes("AAPL", now, &["R"])]));
    for halt in md::HALT_QUOTE_CONDITIONS {
        assert!(!md::quote_executable(
            &q,
            &[codes("AAPL", now, &["R", halt])]
        ));
    }
    // Codes of another symbol or another quote of the symbol say nothing about this one.
    assert!(md::quote_executable(&q, &[codes("MSFT", now, &["Z"])]));
    let earlier = now - chrono::Duration::seconds(5);
    assert!(md::quote_executable(&q, &[codes("AAPL", earlier, &["Z"])]));
    // A halt condition never makes an unusable quote executable.
    let mut one_sided = quote("AAPL", now);
    one_sided.bid = dec("0");
    assert!(!md::quote_executable(&one_sided, &[]));
}

/// R-E 9: a two-sided quote the venue marked halted is stored as not executable, so it voids the
/// last good quote and blocks entries although it is fresh.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_halted_quote_is_fresh_but_not_executable(owner: PgPool) {
    let w = world(owner).await;
    let api = role_pool(&w.owner, "desk_api").await;
    let connection = w.seed.ids.connections[1];
    let now: DateTime<Utc> = "2026-12-01T15:00:00Z".parse().expect("time");
    let mut t = storage::tx::scoped(&api, w.tenant()).await.expect("tx");
    md::set_universe(
        &mut t,
        connection,
        &Universe::new(["AAPL", "MSFT"]).expect("universe"),
        None,
    )
    .await
    .expect("universe");
    t.commit().await.expect("commit");
    let earlier = now - chrono::Duration::seconds(2);
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.expect("tx");
    // A good quote first, then the halted one; MSFT's regular quote stays executable.
    md::record_quotes(&mut t, connection, &[quote("AAPL", earlier)])
        .await
        .expect("good");
    let recorded = md::record_quotes_with_conditions(
        &mut t,
        connection,
        &[quote("AAPL", now), quote("MSFT", now)],
        &[codes("AAPL", now, &["R", "Z"]), codes("MSFT", now, &["R"])],
    )
    .await
    .expect("halted");
    assert_eq!(recorded, 2);
    t.commit().await.expect("commit");
    let halted = md::staleness_now(&w.pool, w.tenant(), w.account(), "AAPL", now)
        .await
        .expect("staleness");
    assert_eq!(halted.freshness.code(), "fresh");
    assert!(!halted.executable && halted.blocks_entry());
    assert_eq!(halted.code(), "quote_not_executable");
    let open = md::staleness_now(&w.pool, w.tenant(), w.account(), "MSFT", now)
        .await
        .expect("staleness");
    assert!(open.executable && !open.blocks_entry());
}
