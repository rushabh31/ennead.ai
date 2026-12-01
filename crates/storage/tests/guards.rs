//! BE-GUARDS: automatic guards per account, the uncovered-shares guard at the supervisor and the
//! bulk cancel of working entry orders. Handlers run as `desk_api` / `desk_worker`, so row-level
//! security and grants are real; the owner pool only seeds and inspects.
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerError, BrokerFill, CommandOutcome};
use domain::error::ErrorCode;
use execution::Side;
use sqlx::PgPool;
use storage::decisions::PrincipalCtx;
use storage::dispatch::ClaimedIntent;
use storage::guards::{self, Guards};
use storage::testkit::{role_pool, second_tenant};
use storage::{tx, StorageError};
use support::*;

fn who(w: &World) -> PrincipalCtx {
    PrincipalCtx {
        tenant: w.tenant(),
        user: Some(w.seed.ids.user),
    }
}

async fn api(w: &World) -> PgPool {
    role_pool(&w.owner, "desk_api").await
}

async fn get(pool: &PgPool, w: &World, account: domain::ids::AccountId) -> Guards {
    let mut t = tx::scoped_read(pool, w.tenant()).await.unwrap();
    guards::get(&mut t, account).await.unwrap()
}

async fn save(
    pool: &PgPool,
    w: &World,
    account: domain::ids::AccountId,
    g: Guards,
) -> Result<Guards, StorageError> {
    let mut t = tx::scoped(pool, w.tenant()).await.unwrap();
    let out = guards::save(&mut t, &who(w), account, g).await;
    if out.is_ok() {
        t.commit().await.unwrap();
    }
    out
}

const ALL_ON: Guards = Guards {
    daily_loss: true,
    stale_data: true,
    agent_timeout: true,
    uncovered: true,
    authority_expiry: true,
};

mod crud {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn guards_default_on_and_round_trip_with_activity(owner: PgPool) {
        let w = world(owner).await;
        let api = api(&w).await;
        assert_eq!(Guards::default(), ALL_ON);
        assert_eq!(get(&api, &w, w.account()).await, ALL_ON);
        let off = Guards {
            stale_data: false,
            agent_timeout: false,
            ..ALL_ON
        };
        assert_eq!(save(&api, &w, w.account(), off).await.unwrap(), off);
        assert_eq!(get(&api, &w, w.account()).await, off);
        // The worker reads what the API wrote.
        assert_eq!(
            guards::current_or_on(&w.pool, w.tenant(), w.account()).await,
            off
        );
        assert_eq!(
            w.text("SELECT kind || '|' || message FROM desk.activity ORDER BY activity_id DESC LIMIT 1")
                .await,
            "Risk|Automatic guards updated: stale data off, agent timeout off"
        );
        // Saving the same switches again is a no-op for the log.
        save(&api, &w, w.account(), off).await.unwrap();
        assert_eq!(
            w.count("SELECT count(*) FROM desk.activity WHERE message LIKE 'Automatic guards%'")
                .await,
            1
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn guards_on_a_live_account_keep_the_locked_four_on(owner: PgPool) {
        let w = world(owner).await;
        let api = api(&w).await;
        let live = w.seed.ids.live_account;
        for off in [
            // R4-7: the daily-loss guard is locked on in the live book.
            Guards {
                daily_loss: false,
                ..ALL_ON
            },
            Guards {
                stale_data: false,
                ..ALL_ON
            },
            Guards {
                uncovered: false,
                ..ALL_ON
            },
            Guards {
                authority_expiry: false,
                ..ALL_ON
            },
        ] {
            let Err(StorageError::Api(e)) = save(&api, &w, live, off).await else {
                panic!("a live account cannot switch {off:?}");
            };
            assert_eq!((e.code, e.http_status()), (ErrorCode::Validation, 422));
            assert_eq!(e.message, guards::LIVE_LOCKED_MESSAGE);
        }
        assert_eq!(get(&api, &w, live).await, ALL_ON);
        let allowed = Guards {
            agent_timeout: false,
            ..ALL_ON
        };
        assert_eq!(save(&api, &w, live, allowed).await.unwrap(), allowed);
        // The database refuses it too.
        for column in ["uncovered", "daily_loss"] {
            let refused = sqlx::query(&format!(
                "UPDATE desk.account_guard SET {column} = false WHERE account_id = $1"
            ))
            .bind(live.as_uuid())
            .execute(&w.owner)
            .await
            .unwrap_err();
            assert!(
                refused.to_string().contains("account_guard_live_locked"),
                "{refused}"
            );
        }
        // R4-10: the row's environment cannot be rewritten to escape the live lock.
        let moved = sqlx::query(
            "UPDATE desk.account_guard SET environment = 'paper' WHERE account_id = $1",
        )
        .bind(live.as_uuid())
        .execute(&api)
        .await;
        assert!(
            moved.is_err(),
            "desk_api must not rewrite account_guard.environment"
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn guards_are_tenant_scoped_and_read_only_for_the_worker(owner: PgPool) {
        let w = world(owner).await;
        let api = api(&w).await;
        let b = second_tenant(&w.owner).await;
        let mut t = tx::scoped_read(&api, b.ids.tenant).await.unwrap();
        assert!(matches!(
            guards::get(&mut t, w.account()).await,
            Err(StorageError::NotFound("account"))
        ));
        drop(t);
        let mut t = tx::scoped(&api, b.ids.tenant).await.unwrap();
        let p = PrincipalCtx {
            tenant: b.ids.tenant,
            user: Some(b.ids.user),
        };
        assert!(matches!(
            guards::save(&mut t, &p, w.account(), ALL_ON).await,
            Err(StorageError::NotFound("account"))
        ));
        drop(t);
        save(
            &api,
            &w,
            w.account(),
            Guards {
                daily_loss: false,
                ..ALL_ON
            },
        )
        .await
        .unwrap();
        // Tenant B sees no row of tenant A, and its worker reads all on for its own account.
        let rows: i64 = {
            let mut t = tx::scoped_read(&api, b.ids.tenant).await.unwrap();
            sqlx::query_scalar("SELECT count(*) FROM desk.account_guard")
                .fetch_one(&mut *t)
                .await
                .unwrap()
        };
        assert_eq!(rows, 0);
        // desk_worker may read but not write.
        let mut t = tx::scoped(&w.pool, w.tenant()).await.unwrap();
        let denied = sqlx::query("UPDATE desk.account_guard SET daily_loss = true")
            .execute(&mut *t)
            .await
            .unwrap_err();
        assert!(denied.to_string().contains("permission denied"), "{denied}");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_guard_read_that_fails_is_all_on(owner: PgPool) {
        let w = world(owner).await;
        let api = api(&w).await;
        save(
            &api,
            &w,
            w.account(),
            Guards {
                agent_timeout: false,
                ..ALL_ON
            },
        )
        .await
        .unwrap();
        // desk_research has no grant on the table: the read fails and fails closed.
        let research = role_pool(&w.owner, "desk_research").await;
        assert_eq!(
            guards::current_or_on(&research, w.tenant(), w.account()).await,
            ALL_ON
        );
    }
}

// ----- the uncovered-shares guard at the supervisor ---------------------------------------------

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
            code: "rejected:stop_not_allowed".into(),
            message: "no".into(),
        },
        response_digest: None,
    }
}

/// A run holding `qty` shares after its entry filled, and the writer epoch.
async fn bought(w: &World, qty: i64) -> (Run, Entry, i64) {
    let epoch = storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1")
        .await
        .expect("lease");
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    let claimed = claim(w, epoch).await.expect("entry claim");
    record(w, &claimed, accepted("SIM-1")).await;
    let fill = BrokerFill {
        execution_id: "E1".into(),
        client_order_id: Some(entry.client.clone()),
        side: Side::Buy,
        qty,
        price: dec("50.00"),
        fee: dec("0.10"),
        venue_time: at(12),
        raw_digest: "sha256:raw".into(),
        symbol: None,
    };
    storage::booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, &fill, None)
        .await
        .expect("book");
    (run, entry, epoch)
}

/// The supervisor places the stop and the venue rejects it.
async fn stop_rejected(w: &World, run: &Run, epoch: i64) {
    storage::positions::supervise(&w.pool, w.tenant(), run.id, None)
        .await
        .expect("supervise");
    let stop = claim(w, epoch).await.expect("stop");
    record(w, &stop, rejected()).await;
}

mod uncovered {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn guards_uncovered_on_blocks_new_entries_with_a_critical_break(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, epoch) = bought(&w, 10).await;
        stop_rejected(&w, &run, epoch).await;
        assert_eq!(
            w.open_breaks().await,
            vec![("uncovered_quantity".into(), "critical".into())]
        );
        assert_eq!(w.events(&run, "protection.uncovered").await, 1);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn guards_uncovered_off_still_alerts_but_does_not_block(owner: PgPool) {
        let w = world(owner).await;
        let api = api(&w).await;
        save(
            &api,
            &w,
            w.account(),
            Guards {
                uncovered: false,
                ..ALL_ON
            },
        )
        .await
        .unwrap();
        let (run, _, epoch) = bought(&w, 10).await;
        stop_rejected(&w, &run, epoch).await;
        // Still recorded and shown, but not a critical break, so new entries are not blocked.
        assert_eq!(
            w.open_breaks().await,
            vec![("uncovered_quantity".into(), "warning".into())]
        );
        assert_eq!(w.events(&run, "protection.uncovered").await, 1);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn guards_uncovered_switch_moves_breaks_already_open(owner: PgPool) {
        let w = world(owner).await;
        let api = api(&w).await;
        let (run, _, epoch) = bought(&w, 10).await;
        stop_rejected(&w, &run, epoch).await;
        let off = Guards {
            uncovered: false,
            ..ALL_ON
        };
        save(&api, &w, w.account(), off).await.unwrap();
        assert_eq!(
            w.open_breaks().await,
            vec![("uncovered_quantity".into(), "warning".into())]
        );
        save(&api, &w, w.account(), ALL_ON).await.unwrap();
        assert_eq!(
            w.open_breaks().await,
            vec![("uncovered_quantity".into(), "critical".into())]
        );
    }
}

// ----- cancel working entry orders --------------------------------------------------------------

mod cancel_working {
    use super::*;
    use storage::orders_bulk;

    async fn cancel(w: &World, key: &str) -> orders_bulk::CancelWorkingDto {
        let api = api(w).await;
        orders_bulk::cancel_working(&api, &who(w), w.account(), key)
            .await
            .expect("cancel working")
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn cancel_working_cancels_unfilled_entries_and_is_idempotent(owner: PgPool) {
        let w = world(owner).await;
        let run = w.run(2001, 11, "approved").await;
        let entry = w.entry(&run).await;
        let out = cancel(&w, "cancel-all-01").await;
        assert_eq!(out.account_id, w.account());
        assert_eq!(out.canceled.len(), 1);
        assert_eq!(out.canceled[0].intent_id, entry.id);
        assert_eq!(out.canceled[0].state.as_str(), "cancel_pending");
        assert!(out.skipped.is_empty());
        assert_eq!(
            w.count("SELECT count(*) FROM desk.outbox WHERE event_type = 'cancel.requested'")
                .await,
            1
        );
        // The same key replays the same answer; a new key finds nothing more to cancel.
        let replay = cancel(&w, "cancel-all-01").await;
        assert_eq!(replay.canceled.len(), 1);
        let again = cancel(&w, "cancel-all-02").await;
        assert!(again.canceled.is_empty());
        assert_eq!(
            w.count("SELECT count(*) FROM desk.outbox WHERE event_type = 'cancel.requested'")
                .await,
            1
        );
        assert_eq!(
            w.text("SELECT kind || '|' || message FROM desk.activity ORDER BY activity_id DESC LIMIT 1")
                .await,
            "Execution|Working orders cancelled: 1"
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn cancel_working_leaves_filled_shares_and_protection_alone(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, epoch) = bought(&w, 40).await;
        storage::positions::supervise(&w.pool, w.tenant(), run.id, None)
            .await
            .expect("supervise");
        let stop = claim(&w, epoch).await.expect("stop");
        record(&w, &stop, accepted("SIM-2")).await;
        let before = w
            .text(
                "SELECT string_agg(kind || ':' || state, ',' ORDER BY kind) FROM desk.order_intent",
            )
            .await;
        let out = cancel(&w, "cancel-all-03").await;
        assert!(out.canceled.is_empty(), "{:?}", out.canceled);
        assert_eq!(
            w.text(
                "SELECT string_agg(kind || ':' || state, ',' ORDER BY kind) FROM desk.order_intent"
            )
            .await,
            before
        );
        assert_eq!(
            w.count("SELECT count(*) FROM desk.outbox WHERE event_type = 'cancel.requested'")
                .await,
            0
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn cancel_working_reports_in_flight_entries_as_skipped(owner: PgPool) {
        let w = world(owner).await;
        let run = w.run(2001, 11, "approved").await;
        let entry = w.entry(&run).await;
        sqlx::query(
            "UPDATE desk.order_intent SET state = 'submission_unknown' WHERE intent_id = $1",
        )
        .bind(entry.id.as_uuid())
        .execute(&w.owner)
        .await
        .unwrap();
        let out = cancel(&w, "cancel-all-04").await;
        assert!(out.canceled.is_empty());
        assert_eq!(out.skipped.len(), 1);
        assert_eq!(out.skipped[0].intent_id, entry.id);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn cancel_working_is_tenant_scoped_and_runs_on_live(owner: PgPool) {
        let w = world(owner).await;
        let api = api(&w).await;
        let b = second_tenant(&w.owner).await;
        let p = PrincipalCtx {
            tenant: b.ids.tenant,
            user: Some(b.ids.user),
        };
        assert!(matches!(
            orders_bulk::cancel_working(&api, &p, w.account(), "cancel-all-05").await,
            Err(StorageError::NotFound("account"))
        ));
        let out =
            orders_bulk::cancel_working(&api, &who(&w), w.seed.ids.live_account, "cancel-all-06")
                .await
                .expect("a live account with nothing working");
        assert!(out.canceled.is_empty());
    }
}
