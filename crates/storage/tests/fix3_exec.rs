//! Fix round 3, FIX3-EXEC (storage side): an oversized working stop is shrunk to the venue's shares
//! (V-3 leftover), a live connection holding exposure cannot be withdrawn or rebound (0022), and
//! unreadable fill activities are recorded one by one.
#[path = "b1/support.rs"]
mod support;

use sqlx::PgPool;
use support::*;
use uuid::Uuid;

// ---------------------------------------------------------------------------------------------
// 0022: a live connection with exposure is never withdrawn or rebound.
// ---------------------------------------------------------------------------------------------

/// Saves the live broker (step 1) as `desk_api`: the live account's live_access connection.
async fn live_connection(w: &World) -> Uuid {
    use storage::live_access::{self, BrokerInput, LiveBroker};
    let api = storage::testkit::role_pool(&w.owner, "desk_api").await;
    let now: chrono::DateTime<chrono::Utc> = "2036-12-01T15:00:00Z".parse().unwrap();
    live_access::save_broker(
        &api,
        w.tenant(),
        w.seed.ids.user,
        BrokerInput {
            broker: LiveBroker::Alpaca,
            alias: "Main".into(),
            credential_ref: "vault:alpaca-live".into(),
        },
        true,
        now,
    )
    .await
    .unwrap();
    sqlx::query_scalar(
        "SELECT connection_id FROM desk.live_access WHERE account_id = $1 AND connection_id IS NOT NULL",
    )
    .bind(w.seed.ids.live_account.as_uuid())
    .fetch_one(&w.owner)
    .await
    .unwrap()
}

/// A working protective stop on the live account (no run), inserted as the superuser.
async fn live_stop(w: &World) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
           client_order_id, kind, side, order_type, decision_digest, strategy_digest,
           instrument_id, quantity, fee_cap_usd, expires_at, state, leaves_qty, gateway)
         VALUES ($1, $2, 'live', $3, $4, 'protective', 'sell', 'market', 'd', 's', 'AAPL', 5, 1,
           now() + interval '1 day', 'acknowledged', 5, 'alpaca_live')",
    )
    .bind(w.tenant().as_uuid())
    .bind(w.seed.ids.live_account.as_uuid())
    .bind(id)
    .bind(format!("desk-{}", id.simple()))
    .execute(&w.owner)
    .await
    .unwrap();
    id
}

/// Runs `sql` (with `$1` = the connection) as `role`, scoped to the tenant.
async fn update_as(w: &World, role: &str, sql: &str, connection: Uuid) -> Result<u64, String> {
    let pool = storage::testkit::role_pool(&w.owner, role).await;
    let mut tx = storage::tx::scoped(&pool, w.tenant()).await.unwrap();
    let done = sqlx::query(sql)
        .bind(connection)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(done.rows_affected())
}

const GUARD: &str = "live connection holds exposure";

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_live_connection_with_exposure_is_never_withdrawn_or_rebound(owner: PgPool) {
    let w = world(owner).await;
    let connection = live_connection(&w).await;
    let stop = live_stop(&w).await;
    let refused = [
        "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE connection_id = $1",
        "UPDATE desk.broker_connection SET external_account_ref = 'OTHER-1' WHERE connection_id = $1",
        "UPDATE desk.broker_connection SET broker = 'robinhood_mcp' WHERE connection_id = $1",
    ];
    for sql in refused {
        let r = update_as(&w, "desk_api", sql, connection).await;
        assert!(r.as_ref().is_err_and(|e| e.contains(GUARD)), "{sql}: {r:?}");
        // The guard holds for every role, the owner included.
        let owner = sqlx::query(sql).bind(connection).execute(&w.owner).await;
        assert!(
            owner.as_ref().is_err_and(|e| e.to_string().contains(GUARD)),
            "owner {sql}: {owner:?}"
        );
    }
    // Other columns still change.
    let alias = "UPDATE desk.broker_connection SET alias = 'Renamed' WHERE connection_id = $1";
    assert_eq!(update_as(&w, "desk_api", alias, connection).await, Ok(1));
    // desk_worker writes only config, which the guard leaves alone; it may not touch the status.
    let config =
        "UPDATE desk.broker_connection SET config = config || '{\"x\":1}' WHERE connection_id = $1";
    assert_eq!(
        update_as(&w, "desk_worker", config, connection).await,
        Ok(1)
    );
    let worker_withdraw =
        "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE connection_id = $1";
    let r = update_as(&w, "desk_worker", worker_withdraw, connection).await;
    assert!(
        r.as_ref().is_err_and(|e| e.contains("permission denied")),
        "{r:?}"
    );
    // An unpublished command is exposure too, even on a finished intent.
    sqlx::query("UPDATE desk.order_intent SET state = 'canceled' WHERE intent_id = $1")
        .bind(stop)
        .execute(&w.owner)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO desk.outbox (tenant_id, account_id, environment, intent_id, event_type)
         SELECT tenant_id, account_id, environment, intent_id, 'cancel.requested'
           FROM desk.order_intent WHERE intent_id = $1",
    )
    .bind(stop)
    .execute(&w.owner)
    .await
    .unwrap();
    let r = update_as(&w, "desk_api", refused[0], connection).await;
    assert!(r.as_ref().is_err_and(|e| e.contains(GUARD)), "{r:?}");
    // A held reservation is exposure.
    sqlx::query("UPDATE desk.outbox SET published_at = now() WHERE intent_id = $1")
        .bind(stop)
        .execute(&w.owner)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO desk.risk_reservation (tenant_id, account_id, environment, intent_id,
           mandate_id, reserved_usd, remaining_usd, state)
         VALUES ($1, $2, 'live', $3, $4, 10, 10, 'held')",
    )
    .bind(w.tenant().as_uuid())
    .bind(w.seed.ids.live_account.as_uuid())
    .bind(stop)
    .bind(w.seed.ids.mandate.as_uuid())
    .execute(&w.owner)
    .await
    .unwrap();
    let r = update_as(&w, "desk_api", refused[0], connection).await;
    assert!(r.as_ref().is_err_and(|e| e.contains(GUARD)), "{r:?}");
    sqlx::query("UPDATE desk.risk_reservation SET state = 'released', released_at = now()")
        .execute(&w.owner)
        .await
        .unwrap();
    // Nothing open: the user may withdraw and rebind.
    assert_eq!(
        update_as(&w, "desk_api", refused[1], connection).await,
        Ok(1)
    );
    assert_eq!(
        update_as(&w, "desk_api", refused[0], connection).await,
        Ok(1)
    );
}

/// The guard covers only a live account's live_access connection: the paper account's connections
/// switch as before while it holds positions.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_paper_connection_with_exposure_still_switches(owner: PgPool) {
    let w = world(owner).await;
    live_connection(&w).await;
    let run = w.run(2001, 11, "approved").await;
    w.entry(&run).await;
    let sim: Uuid = sqlx::query_scalar(
        "SELECT connection_id FROM desk.broker_connection WHERE broker = 'simulator' LIMIT 1",
    )
    .fetch_one(&w.owner)
    .await
    .unwrap();
    let withdraw =
        "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE connection_id = $1";
    assert_eq!(update_as(&w, "desk_api", withdraw, sim).await, Ok(1));
}

// ---------------------------------------------------------------------------------------------
// V-3 leftover: a working stop larger than the venue's shares is shrunk to them.
// ---------------------------------------------------------------------------------------------

mod oversized_stop {
    use super::*;
    use brokers::{BrokerError, BrokerFill, CommandOutcome};
    use execution::Side;
    use storage::booking::BookOutcome;
    use storage::dispatch::ClaimedIntent;
    use storage::reconcile::SharedVenueReading;

    fn fill(client: &str, id: &str, side: Side, qty: i64, bar: u32) -> BrokerFill {
        BrokerFill {
            execution_id: id.into(),
            client_order_id: Some(client.into()),
            side,
            qty,
            price: dec("50.00"),
            fee: dec("0.10"),
            venue_time: at(bar),
            raw_digest: "sha256:raw".into(),
            symbol: None,
        }
    }

    async fn book(w: &World, f: &BrokerFill) -> BookOutcome {
        storage::booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, f, None)
            .await
            .expect("book")
    }

    fn accepted(id: &str) -> CommandOutcome {
        CommandOutcome::Accepted {
            broker_order_id: id.into(),
            native_status: "accepted".into(),
            response_digest: "sha256:r".into(),
        }
    }

    fn rejected() -> CommandOutcome {
        CommandOutcome::Rejected {
            error: BrokerError::Rejected {
                code: "rejected:insufficient_qty".into(),
                message: "no".into(),
            },
            response_digest: None,
        }
    }

    async fn claim(w: &World, epoch: i64) -> Option<ClaimedIntent> {
        storage::dispatch::claim_next(&w.pool, w.tenant(), w.account(), "w1", epoch)
            .await
            .expect("claim")
    }

    async fn record(w: &World, c: &ClaimedIntent, o: CommandOutcome) {
        storage::dispatch::record_outcome(&w.pool, w.tenant(), c, &o)
            .await
            .expect("record")
    }

    async fn supervise(w: &World, run: &Run) -> usize {
        storage::positions::supervise(&w.pool, w.tenant(), run.id, None)
            .await
            .expect("supervise")
    }

    /// `(state, quantity, filled, leaves)` of the protective order.
    async fn stop_row(w: &World) -> (String, i64, i64, i64) {
        sqlx::query_as(
            "SELECT state, quantity, filled_qty, leaves_qty FROM desk.order_intent
              WHERE kind = 'protective'",
        )
        .fetch_one(&w.owner)
        .await
        .expect("stop")
    }

    fn row(state: &str, quantity: i64, filled: i64, leaves: i64) -> (String, i64, i64, i64) {
        (state.into(), quantity, filled, leaves)
    }

    async fn stop_client(w: &World) -> String {
        w.text("SELECT client_order_id FROM desk.order_intent WHERE kind = 'protective'")
            .await
    }

    pub(super) async fn protected_for(w: &World, qty: i64) -> (Run, i64) {
        protected(w, qty).await
    }

    pub(super) async fn claim_for(w: &World, epoch: i64) -> Option<ClaimedIntent> {
        claim(w, epoch).await
    }

    pub(super) async fn accept(w: &World, c: &ClaimedIntent) {
        record(w, c, accepted("SIM-9")).await
    }

    pub(super) async fn reject(w: &World, c: &ClaimedIntent) {
        record(w, c, rejected()).await
    }

    /// Unpublished replace commands.
    pub(super) async fn claim_for_peek(w: &World) -> i64 {
        w.count(
            "SELECT count(*) FROM desk.outbox WHERE published_at IS NULL
              AND event_type = 'replace.requested'",
        )
        .await
    }

    /// A run holding `qty` shares with its stop for `qty` working at the venue.
    async fn protected(w: &World, qty: i64) -> (Run, i64) {
        let epoch = storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1")
            .await
            .expect("lease");
        let run = w.run(2001, 11, "approved").await;
        let entry = w.entry(&run).await;
        let claimed = claim(w, epoch).await.expect("entry claim");
        record(w, &claimed, accepted("SIM-1")).await;
        let e1 = fill(&entry.client, "E1", Side::Buy, qty, 12);
        assert_eq!(book(w, &e1).await, BookOutcome::Booked);
        supervise(w, &run).await;
        let stop = claim(w, epoch).await.expect("stop");
        assert_eq!(stop.request.qty, qty);
        record(w, &stop, accepted("SIM-2")).await;
        (run, epoch)
    }

    /// The comparison has confirmed (break open) that the venue holds `venue` of the books'
    /// `desk` shares of SYN:KITE.
    async fn venue_short(w: &World, venue: i64, desk: i64) {
        sqlx::query(
            "INSERT INTO desk.venue_comparison (tenant_id, account_id, environment,
               broker_cash_baseline, ledger_cash_baseline, cash_baseline_at, pending, compared_at)
             VALUES ($1, $2, 'paper', 0, 0, now(), $3, now())
             ON CONFLICT (tenant_id, account_id) DO UPDATE SET pending = excluded.pending",
        )
        .bind(w.tenant().as_uuid())
        .bind(w.account().as_uuid())
        .bind(serde_json::json!({ "positions": {
            "SYN:KITE": { "venue": venue, "desk": desk, "offset": 0 } } }))
        .execute(&w.owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.reconciliation_break
                (tenant_id, break_id, account_id, environment, kind, severity, details)
             SELECT $1, gen_random_uuid(), $2, 'paper', 'position_mismatch', 'critical',
                    '{\"ref\": \"venue:shared:SYN:KITE\"}'
              WHERE NOT EXISTS (SELECT 1 FROM desk.reconciliation_break
                                 WHERE details->>'ref' = 'venue:shared:SYN:KITE' AND status = 'open')",
        )
        .bind(w.tenant().as_uuid())
        .bind(w.account().as_uuid())
        .execute(&w.owner)
        .await
        .unwrap();
    }

    async fn break_open(w: &World) -> bool {
        w.count(
            "SELECT count(*) FROM desk.reconciliation_break
              WHERE details->>'ref' = 'venue:shared:SYN:KITE' AND status = 'open'",
        )
        .await
            == 1
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_working_stop_is_shrunk_to_the_venues_fewer_shares(owner: PgPool) {
        let w = world(owner).await;
        let (run, epoch) = protected(&w, 40).await;
        venue_short(&w, 25, 40).await;
        supervise(&w, &run).await;
        assert_eq!(stop_row(&w).await, row("replace_pending", 40, 0, 40));
        let replace = claim(&w, epoch).await.expect("replace");
        assert_eq!(replace.event_type, "replace.requested");
        assert_eq!(replace.request.qty, 25);
        record(&w, &replace, accepted("SIM-3")).await;
        assert_eq!(stop_row(&w).await, row("acknowledged", 25, 0, 25));
        // A fixed point: the stop is not grown back to the books' 40.
        supervise(&w, &run).await;
        assert!(claim(&w, epoch).await.is_none(), "nothing more to send");
        assert_eq!(stop_row(&w).await, row("acknowledged", 25, 0, 25));
        assert!(break_open(&w).await, "the break stays open");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_stop_is_cancelled_when_the_venue_holds_no_shares(owner: PgPool) {
        let w = world(owner).await;
        let (run, epoch) = protected(&w, 40).await;
        venue_short(&w, 0, 40).await;
        supervise(&w, &run).await;
        let cancel = claim(&w, epoch).await.expect("cancel");
        assert_eq!(cancel.event_type, "cancel.requested");
        assert!(break_open(&w).await);
        // No new stop is placed for shares the venue does not hold.
        record(&w, &cancel, accepted("SIM-2")).await;
        supervise(&w, &run).await;
        assert!(claim(&w, epoch).await.is_none());
    }

    /// FIX3 C: the cap is what the venue holds now; the stop's own earlier fills already left the
    /// venue and are not subtracted a second time. Stop 10, 3 filled, venue 5: the stop works 5.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_cap_does_not_subtract_the_stops_own_fills_twice(owner: PgPool) {
        let w = world(owner).await;
        let (run, epoch) = protected(&w, 10).await;
        let s1 = fill(&stop_client(&w).await, "S1", Side::Sell, 3, 13);
        assert_eq!(book(&w, &s1).await, BookOutcome::Booked);
        assert_eq!(stop_row(&w).await, row("partially_filled", 10, 3, 7));
        venue_short(&w, 5, 7).await;
        supervise(&w, &run).await;
        let replace = claim(&w, epoch).await.expect("replace");
        assert_eq!(replace.event_type, "replace.requested");
        assert_eq!(
            replace.request.qty,
            3 + 5,
            "3 filled plus 5 still protected"
        );
        record(&w, &replace, accepted("SIM-3")).await;
        assert_eq!(stop_row(&w).await, row("partially_filled", 8, 3, 5));
    }

    /// A refused shrink leaves the stop as the venue works it, the break open, and is asked again
    /// at the next comparison; the stop is never cancelled while the venue holds shares.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_refused_shrink_is_retried_and_never_turned_into_a_cancel(owner: PgPool) {
        let w = world(owner).await;
        let (run, epoch) = protected(&w, 40).await;
        let cash = dec("100000");
        let reading = |venue: i64| SharedVenueReading {
            cash,
            positions: vec![("SYN:KITE".into(), venue)],
            open_orders: Vec::new(),
        };
        let compare = |venue: i64| {
            let w = &w;
            let r = reading(venue);
            async move {
                storage::reconcile::compare_shared_venue(&w.pool, w.tenant(), w.account(), &r)
                    .await
                    .expect("compare")
            }
        };
        // Baseline, confirmed, then someone sells 15 by hand: seen twice, the break opens and
        // the reconciler shrinks the stop in the same pass.
        compare(40).await;
        compare(40).await;
        compare(25).await;
        assert_eq!(stop_row(&w).await, row("acknowledged", 40, 0, 40));
        compare(25).await;
        assert!(break_open(&w).await);
        assert_eq!(stop_row(&w).await, row("replace_pending", 40, 0, 40));
        for _ in 0..3 {
            let replace = claim(&w, epoch).await.expect("replace");
            assert_eq!(replace.event_type, "replace.requested");
            assert_eq!(replace.request.qty, 25);
            record(&w, &replace, rejected()).await;
            assert_eq!(stop_row(&w).await, row("acknowledged", 40, 0, 40));
            // Past the rejection limit the supervisor neither cancels nor gives up silently.
            supervise(&w, &run).await;
            let queued = w
                .count(
                    "SELECT count(*) FROM desk.outbox WHERE published_at IS NULL
                      AND event_type = 'cancel.requested'",
                )
                .await;
            assert_eq!(queued, 0, "never cancelled while the venue holds shares");
            assert!(break_open(&w).await, "the break stays open");
            // The next comparison asks again (the supervisor may have asked already).
            compare(25).await;
        }
        let replace = claim(&w, epoch).await.expect("replace");
        record(&w, &replace, accepted("SIM-3")).await;
        assert_eq!(stop_row(&w).await, row("acknowledged", 25, 0, 25));
        assert!(break_open(&w).await);
        compare(25).await;
        assert!(claim(&w, epoch).await.is_none(), "a fixed point");
    }
}

mod written_off {
    use super::*;

    /// A write-off of the venue difference resets the comparison's baseline; the sell cap stays
    /// while the books still show the shares the venue no longer holds: the shrunk stop is never
    /// grown back to the books' quantity.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_written_off_difference_keeps_the_sell_cap(owner: PgPool) {
        use storage::reconcile::{dispose_break, DisposeInput, Disposition, SharedVenueReading};
        let w = world(owner).await;
        let (run, epoch) = oversized_stop::protected_for(&w, 40).await;
        let compare = |venue: i64| {
            let w = &w;
            let r = SharedVenueReading {
                cash: dec("100000"),
                positions: vec![("SYN:KITE".into(), venue)],
                open_orders: Vec::new(),
            };
            async move {
                storage::reconcile::compare_shared_venue(&w.pool, w.tenant(), w.account(), &r)
                    .await
                    .expect("compare")
            }
        };
        for venue in [40, 40, 25, 25] {
            compare(venue).await;
        }
        // The venue refuses the shrink twice (past the supervisor's rejection limit).
        for _ in 0..2 {
            let replace = oversized_stop::claim_for(&w, epoch).await.expect("replace");
            assert_eq!(replace.request.qty, 25);
            oversized_stop::reject(&w, &replace).await;
            storage::positions::supervise(&w.pool, w.tenant(), run.id, None)
                .await
                .unwrap();
            if oversized_stop::claim_for_peek(&w).await == 0 {
                compare(25).await;
            }
        }
        let break_id: Uuid = sqlx::query_scalar(
            "SELECT break_id FROM desk.reconciliation_break
              WHERE status = 'open' AND details->>'ref' = 'venue:shared:SYN:KITE'",
        )
        .fetch_one(&w.owner)
        .await
        .unwrap();
        let api = storage::testkit::role_pool(&w.owner, "desk_api").await;
        dispose_break(
            &api,
            w.tenant(),
            w.account(),
            break_id,
            DisposeInput {
                disposition: Disposition::WrittenOff,
                reason: "Sold 15 by hand in the broker app.".into(),
                user: w.seed.ids.user,
                idempotency_key: "dispose-w".into(),
                request_hash: "h-w".into(),
            },
        )
        .await
        .unwrap();
        // Written off: the next comparison still asks for the shrink (never a cancel), and once
        // it is done the stop is never grown back, through the reset and its confirmation.
        compare(25).await;
        let replace = oversized_stop::claim_for(&w, epoch)
            .await
            .expect("the refused shrink is asked again after the write-off");
        assert_eq!(replace.event_type, "replace.requested");
        assert_eq!(replace.request.qty, 25);
        oversized_stop::accept(&w, &replace).await;
        for step in 0..3 {
            if step > 0 {
                compare(25).await;
            }
            storage::positions::supervise(&w.pool, w.tenant(), run.id, None)
                .await
                .unwrap();
            assert!(
                oversized_stop::claim_for(&w, epoch).await.is_none(),
                "step {step}: the stop is not grown back"
            );
        }
        assert_eq!(
            w.count("SELECT count(*) FROM desk.outbox WHERE event_type = 'cancel.requested'")
                .await,
            0,
            "never cancelled"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Review E: the send-time strategy check reads the claimed entry itself.
// ---------------------------------------------------------------------------------------------

/// Unlocks the live account (all five steps) as `desk_api`, years ahead of the database clock.
async fn unlock_live(w: &World) -> chrono::DateTime<chrono::Utc> {
    use domain::live::{ExpiryChoice, LiveAuthority, LiveLimits};
    use storage::live_access::{self, BrokerReading};
    let api = storage::testkit::role_pool(&w.owner, "desk_api").await;
    let (tenant, user, paper, mandate) = (
        w.tenant(),
        w.seed.ids.user,
        w.seed.ids.paper_account,
        w.seed.ids.mandate,
    );
    let now: chrono::DateTime<chrono::Utc> = "2036-12-01T15:00:00Z".parse().unwrap();
    live_connection(w).await;
    sqlx::raw_sql(&format!(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
           mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
           idempotency_key, request_hash, created_at)
         VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 'R-3001', '{paper}',
           'paper', '{mandate}', 1, 'full_team', 'earnings-session', 'test', 'Closed', '[]',
           'proof-run', 'h', now());
         INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, trade_id, status, body,
           journal_watermark, usage_watermark)
         VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 1, gen_random_uuid(),
           'final', '{{\"net_contribution\":\"26.40\",\"open_quantity\":0,
                      \"reconciled_at\":\"2026-11-20T16:00:00Z\"}}', 'j', 'u');"
    ))
    .execute(&w.owner)
    .await
    .unwrap();
    let limits = LiveLimits {
        capital: dec("2050"),
        planned_loss: dec("25"),
        stress_limit: dec("55"),
        daily_loss: dec("100"),
    };
    live_access::save_limits(&api, tenant, user, limits, true, now)
        .await
        .unwrap();
    live_access::save_authority(
        &api,
        tenant,
        user,
        LiveAuthority::Review,
        ExpiryChoice::Days7,
        true,
        now,
    )
    .await
    .unwrap();
    let reading = BrokerReading {
        broker_account_ref: "PA-LIVE-0001".into(),
        cash: dec("5000.00"),
        positions: Vec::new(),
    };
    live_access::unlock(&api, tenant, user, "GO LIVE", reading, true, now)
        .await
        .unwrap();
    now
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_live_entry_without_its_decision_is_refused_at_send(owner: PgPool) {
    use domain::live::{LiveAction, RunSource};
    use storage::live_access::check_send_intent;
    let w = world(owner).await;
    let now = unlock_live(&w).await;
    let (tenant, live) = (w.tenant(), w.seed.ids.live_account);
    let worker = w.pool.clone();
    let entry = LiveAction::Entry {
        run_source: RunSource::Market,
        automatic: false,
    };
    // A live entry intent with no decision, nothing in flight.
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
           client_order_id, kind, side, order_type, decision_digest, strategy_digest,
           instrument_id, quantity, limit_usd, fee_cap_usd, expires_at, state, leaves_qty, gateway)
         VALUES ($1, $2, 'live', $3, $4, 'entry', 'buy', 'limit', 'd', 's', 'AAPL', 1, 189.40, 1,
           now() + interval '1 day', 'ready', 1, 'alpaca_live')",
    )
    .bind(tenant.as_uuid())
    .bind(live.as_uuid())
    .bind(id)
    .bind(format!("desk-{}", id.simple()))
    .execute(&w.owner)
    .await
    .unwrap();
    let refused = |r: Result<(), storage::StorageError>| {
        matches!(r, Err(storage::StorageError::Api(e))
            if e.code == domain::error::ErrorCode::LiveDisabled)
    };
    let intent = domain::ids::IntentId::from_uuid(id);
    let missing = domain::ids::IntentId::from_uuid(Uuid::new_v4());
    for target in [intent, missing] {
        let r = check_send_intent(&worker, tenant, live, target, true, now, entry).await;
        assert!(refused(r), "no decision: refused");
        // Exits never read the strategy.
        check_send_intent(&worker, tenant, live, target, true, now, LiveAction::Exit)
            .await
            .expect("an exit is never held back by the strategy check");
    }
}

// ---------------------------------------------------------------------------------------------
// Review F: the way back to the simulator, and a bound Alpaca paper account stays taken.
// ---------------------------------------------------------------------------------------------

async fn alpaca_paper_draft(
    api: &PgPool,
    tenant: domain::ids::TenantId,
) -> domain::ids::ConnectionId {
    use storage::connections::{save_draft, ConnectionDraft};
    let mut tx = storage::tx::scoped(api, tenant).await.unwrap();
    let id: Uuid = sqlx::query_scalar(
        "SELECT connection_id FROM desk.broker_connection
          WHERE broker = 'alpaca' AND environment = 'paper'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let id = domain::ids::ConnectionId::from_uuid(id);
    let draft = ConnectionDraft {
        environment: "Paper".into(),
        alias: "Paper account".into(),
        credential_ref: "vault:broker/alpaca".into(),
        endpoint: "https://paper-api.alpaca.markets".into(),
    };
    save_draft(&mut tx, tenant, id, &draft).await.unwrap();
    tx.commit().await.unwrap();
    id
}

fn switch_input(
    connection: domain::ids::ConnectionId,
    user: domain::ids::UserId,
) -> storage::connections::SwitchInput {
    let key = Uuid::new_v4().to_string();
    storage::connections::SwitchInput {
        connection,
        reason: "Route the paper account.".into(),
        user,
        idempotency_key: key.clone(),
        request_hash: format!("h-{key}"),
        fresh_read: true,
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_unserved_paper_account_can_return_to_the_simulator(owner: PgPool) {
    use storage::connections::switch_routing;
    let a = storage::testkit::seeded(&owner).await;
    let api = storage::testkit::role_pool(&owner, "desk_api").await;
    alpaca_paper_draft(&api, a.ids.tenant).await;
    switch_routing(
        &api,
        a.ids.tenant,
        switch_input(alpaca_paper_draft(&api, a.ids.tenant).await, a.ids.user),
    )
    .await
    .expect("to Alpaca paper");
    // The paper worker does not serve it: the V-11 break.
    sqlx::query(
        "INSERT INTO desk.reconciliation_break
            (tenant_id, break_id, account_id, environment, kind, severity, details)
         VALUES ($1, gen_random_uuid(), $2, 'paper', 'external_activity', 'critical',
                 '{\"ref\": \"binding:alpaca_paper:unserved\"}')",
    )
    .bind(a.ids.tenant.as_uuid())
    .bind(a.ids.paper_account.as_uuid())
    .execute(&owner)
    .await
    .unwrap();
    let sim: Uuid = sqlx::query_scalar(
        "SELECT connection_id FROM desk.broker_connection WHERE tenant_id = $1 AND broker = 'simulator'",
    )
    .bind(a.ids.tenant.as_uuid())
    .fetch_one(&owner)
    .await
    .unwrap();
    switch_routing(
        &api,
        a.ids.tenant,
        switch_input(domain::ids::ConnectionId::from_uuid(sim), a.ids.user),
    )
    .await
    .expect("the unserved break never holds back the way back to the simulator");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_bound_paper_account_stays_taken_while_its_account_routes_to_the_simulator(
    owner: PgPool,
) {
    use storage::connections::{switch_routing, ALPACA_PAPER_TAKEN};
    let a = storage::testkit::seeded(&owner).await;
    let b = storage::testkit::second_tenant(&owner).await;
    let api = storage::testkit::role_pool(&owner, "desk_api").await;
    alpaca_paper_draft(&api, a.ids.tenant).await;
    // Tenant a's connection names the real paper account; a routes to the simulator.
    sqlx::query(
        "UPDATE desk.broker_connection SET external_account_ref = '904837e3-3b76-47ec-b432-046db621571b'
          WHERE tenant_id = $1 AND broker = 'alpaca' AND environment = 'paper'",
    )
    .bind(a.ids.tenant.as_uuid())
    .execute(&owner)
    .await
    .unwrap();
    let cb = alpaca_paper_draft(&api, b.ids.tenant).await;
    let r = switch_routing(&api, b.ids.tenant, switch_input(cb, b.ids.user)).await;
    assert!(
        matches!(&r, Err(storage::StorageError::Api(e)) if e.message == ALPACA_PAPER_TAKEN),
        "{r:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// Review G: an operator's decision on a legacy-key fill is durable.
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_decided_legacy_key_fill_is_not_offered_again(owner: PgPool) {
    use storage::booking::{book_execution, note_unbooked_fill, unseen, BookOutcome};
    use storage::reconcile::{dispose_break, DisposeInput, Disposition};
    let w = world(owner).await;
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    sqlx::query(
        "UPDATE desk.order_intent SET gateway = 'alpaca_paper', broker_order_id = 'order-a'
          WHERE intent_id = $1",
    )
    .bind(entry.id.as_uuid())
    .execute(&w.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.dispatch_attempt (tenant_id, account_id, environment, intent_id,
           event_type, attempt_no, worker_id, writer_epoch, client_order_id, outcome,
           native_order_id, completed_at)
         SELECT tenant_id, account_id, environment, intent_id, 'replace.requested', 1, 'w', 1,
                client_order_id, 'accepted', 'order-b', now()
           FROM desk.order_intent WHERE intent_id = $1",
    )
    .bind(entry.id.as_uuid())
    .execute(&w.owner)
    .await
    .unwrap();
    let fill = |id: &str| brokers::BrokerFill {
        execution_id: id.into(),
        client_order_id: Some(entry.client.clone()),
        side: execution::Side::Buy,
        qty: 10,
        price: dec("50.00"),
        fee: dec("0"),
        venue_time: at(12),
        raw_digest: "sha256:x".into(),
        symbol: Some("KITE".into()),
    };
    let book = |f: brokers::BrokerFill| {
        let w = &w;
        async move { book_execution(&w.pool, w.tenant(), w.account(), World::ENV, &f, None).await }
    };
    assert_eq!(
        book(fill("1b2c3d4e-0000-4000-8000-000000000001"))
            .await
            .unwrap(),
        BookOutcome::Booked
    );
    let b = fill("order-b:10");
    // What the worker does with the refused fill: a critical break.
    let reason = format!("{:#}", book(b.clone()).await.unwrap_err());
    note_unbooked_fill(&w.pool, w.tenant(), w.account(), &b, &reason)
        .await
        .unwrap();
    let break_id: Uuid = sqlx::query_scalar(
        "SELECT break_id FROM desk.reconciliation_break
          WHERE status = 'open' AND details->>'ref' = 'unbooked:order-b:10'",
    )
    .fetch_one(&w.owner)
    .await
    .unwrap();
    // Not decided yet: offered again at every sync (never auto-decided).
    let offered = unseen(&w.pool, w.tenant(), w.account(), std::slice::from_ref(&b))
        .await
        .unwrap();
    assert_eq!(offered.len(), 1);
    let api = storage::testkit::role_pool(&w.owner, "desk_api").await;
    dispose_break(
        &api,
        w.tenant(),
        w.account(),
        break_id,
        DisposeInput {
            disposition: Disposition::VenueConfirmed,
            reason: "Same execution as the legacy-keyed one.".into(),
            user: w.seed.ids.user,
            idempotency_key: "dispose-g".into(),
            request_hash: "h-g".into(),
        },
    )
    .await
    .unwrap();
    // Decided: not offered, not booked, no new break.
    let offered = unseen(&w.pool, w.tenant(), w.account(), std::slice::from_ref(&b))
        .await
        .unwrap();
    assert!(offered.is_empty(), "the decision is durable");
    assert_eq!(book(b).await.unwrap(), BookOutcome::Duplicate);
    let filled = w
        .count(&format!(
            "SELECT filled_qty FROM desk.order_intent WHERE intent_id = '{}'",
            entry.id
        ))
        .await;
    assert_eq!(filled, 10, "never booked twice");
    assert_eq!(
        w.count(
            "SELECT count(*) FROM desk.reconciliation_break
              WHERE status = 'open' AND details->>'ref' = 'unbooked:order-b:10'"
        )
        .await,
        0
    );
}
