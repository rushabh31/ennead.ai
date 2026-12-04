//! Operator position commands, paper only (Rust design §16C, 16D, 16F, 16G; plan 2026-12-04 S4).
//! Commands are submitted as `desk_api`; the worker pool dispatches, books and re-drives
//! (`position_commands::advance`). Quantities come from `rust-design.json#operator` and
//! `#scenarios` (06, 07, 10, 16a/b, 17, 18).
#[path = "b1/support.rs"]
mod support;

use brokers::CommandOutcome;
use domain::enums::{CommandStatus, Controller, OperatorAction};
use domain::error::ErrorCode;
use domain::ids::EpisodeId;
use execution::Side;
use serde_json::Value;
use sqlx::PgPool;
use storage::position_commands as commands;
use storage::position_commands::{CommandInput, CommandReceipt};
use storage::testkit::role_pool;
use storage::{agent_exit, StorageError};
use support::*;
use uuid::Uuid;

/// Named so that `cargo test -p storage position_commands` selects every test here.
mod position_commands {
    use super::*;

    fn vectors() -> Value {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../contracts/test-vectors/rust-design.json"
        );
        serde_json::from_str(&std::fs::read_to_string(path).expect("vector")).expect("json")
    }

    fn operator(id: &str) -> Value {
        vectors()["operator"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["id"] == id)
            .unwrap_or_else(|| panic!("{id}"))
            .clone()
    }

    fn qty(v: &Value) -> i64 {
        v.as_i64().expect("integer")
    }

    fn fill(client: &str, id: &str, side: Side, qty: i64, bar: u32) -> brokers::BrokerFill {
        brokers::BrokerFill {
            execution_id: id.into(),
            client_order_id: Some(client.into()),
            side,
            qty,
            price: dec("50.01"),
            fee: dec("0.00"),
            venue_time: at(bar),
            raw_digest: "sha256:raw".into(),
            symbol: None,
        }
    }

    async fn book(w: &World, f: &brokers::BrokerFill) {
        storage::booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, f, None)
            .await
            .expect("book");
    }

    /// Claims and acknowledges every queued command; returns `(event_type, qty)`.
    async fn send_all(w: &World, epoch: i64) -> Vec<(String, i64)> {
        let mut sent = Vec::new();
        while let Some(c) =
            storage::dispatch::claim_next(&w.pool, w.tenant(), w.account(), "w1", epoch)
                .await
                .expect("claim")
        {
            sent.push((c.event_type.clone(), c.request.qty));
            let outcome = CommandOutcome::Accepted {
                broker_order_id: format!("V-{}", c.intent_id),
                native_status: "accepted".into(),
                response_digest: "sha256:r".into(),
            };
            storage::dispatch::record_outcome(&w.pool, w.tenant(), &c, &outcome)
                .await
                .expect("record");
            assert!(sent.len() < 20);
        }
        sent
    }

    async fn authority(w: &World, authority: &str) {
        sqlx::query(
            "UPDATE desk.mandate_version v SET authority = $2
           FROM desk.mandate m
          WHERE m.mandate_id = $1 AND v.tenant_id = m.tenant_id AND v.mandate_id = m.mandate_id
            AND v.revision = m.active_revision",
        )
        .bind(w.seed.ids.mandate.as_uuid())
        .bind(authority)
        .execute(&w.owner)
        .await
        .expect("authority");
    }

    struct Pos {
        run: Run,
        episode: EpisodeId,
        entry: String,
        epoch: i64,
    }

    /// A run whose entry of `ordered` shares at 50.01 has filled `filled`, protected by its stop.
    async fn position(w: &World, ordered: i64, filled: i64) -> Pos {
        authority(w, "auto_paper").await;
        let epoch = storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1")
            .await
            .expect("lease");
        // The seed funds a 40-share test entry; the vectors' sizes need more room.
        for sql in [
        "UPDATE desk.mandate_allocation SET available_usd = available_usd + 100000",
        "UPDATE desk.account SET available_usd = available_usd + 100000 WHERE environment = 'paper'",
    ] {
        sqlx::query(sql).execute(&w.owner).await.expect("fund");
    }
        let run = w.run(3001, 11, "approved").await;
        let id = Uuid::new_v4();
        let entry = format!("desk-{}", id.simple());
        let mut tx = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
        sqlx::query(
            "SELECT desk.reserve_entry($1,$2,'paper',$3,$4,$5,'sha256:d','sha256:s','SYN:KITE',$9,
            50.01, 10.00, clock_timestamp() + interval '24 hours', $6,$7,$8,'simulator')",
        )
        .bind(w.tenant().as_uuid())
        .bind(w.account().as_uuid())
        .bind(epoch)
        .bind(id)
        .bind(&entry)
        .bind(w.seed.ids.mandate.as_uuid())
        .bind(run.id.as_uuid())
        .bind(run.decision)
        .bind(ordered)
        .execute(&mut *tx)
        .await
        .expect("reserve_entry");
        tx.commit().await.unwrap();
        assert_eq!(send_all(w, epoch).await.len(), 1, "the entry is sent");
        book(w, &fill(&entry, "E1", Side::Buy, filled, 12)).await;
        supervise(w, &run).await;
        send_all(w, epoch).await;
        let episode: Uuid =
            sqlx::query_scalar("SELECT episode_id FROM desk.position_episode WHERE run_id = $1")
                .bind(run.id.as_uuid())
                .fetch_one(&w.owner)
                .await
                .expect("episode");
        Pos {
            run,
            episode: EpisodeId::from_uuid(episode),
            entry,
            epoch,
        }
    }

    async fn supervise(w: &World, run: &Run) {
        storage::positions::supervise(&w.pool, w.tenant(), run.id, None)
            .await
            .expect("supervise");
    }

    fn input(action: OperatorAction, expected: i64, key: &str) -> CommandInput {
        CommandInput {
            action,
            quantity: None,
            percent_bp: None,
            expected_held_qty: expected,
            remainder_owner: Controller::Agent,
            idempotency_key: key.into(),
            request_hash: format!("h-{key}-{expected}"),
        }
    }

    async fn submit(w: &World, p: &Pos, c: CommandInput) -> Result<CommandReceipt, StorageError> {
        let api = role_pool(&w.owner, "desk_api").await;
        commands::submit(&api, w.tenant(), w.seed.ids.user, p.episode, c, at(13)).await
    }

    async fn advance(w: &World, p: &Pos) -> usize {
        commands::advance(&w.pool, w.tenant(), p.run.id)
            .await
            .expect("advance")
    }

    async fn held(w: &World) -> i64 {
        w.count("SELECT held_qty FROM desk.position_episode").await
    }

    /// Working operator exits (kind `exit`), oldest first, as `client:qty`.
    async fn exits(w: &World) -> Vec<(String, i64)> {
        sqlx::query_as(
            "SELECT client_order_id, quantity FROM desk.order_intent WHERE kind = 'exit'
          ORDER BY created_at, intent_id",
        )
        .fetch_all(&w.owner)
        .await
        .unwrap()
    }

    async fn status(w: &World, p: &Pos, key: &str) -> CommandStatus {
        let api = role_pool(&w.owner, "desk_api").await;
        commands::receipt(&api, w.tenant(), p.episode, key)
            .await
            .unwrap()
            .expect("receipt")
            .status
    }

    /// Scenario 06: 25% of 1,000 resolves to 250 and leaves 750; the sell goes through the
    /// supervisor's exit path; once 750 remain the command is completed.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn scenario_06_take_profit_percent(owner: PgPool) {
        let v = operator("06-resolve");
        let w = world(owner).await;
        let p = position(&w, qty(&v["held"]), qty(&v["held"])).await;
        let mut c = input(
            OperatorAction::TakeProfitPercent,
            qty(&v["held"]),
            "tp-06-key",
        );
        c.percent_bp = Some(qty(&v["percent_bp"]) as i32);
        let got = submit(&w, &p, c).await.expect("accepted");
        assert_eq!(got.status, CommandStatus::Working);
        assert_eq!(got.accepted_start_qty, Some(1000));
        assert_eq!(
            got.desired_residual_qty,
            Some(qty(&v["expect"]["desired_residual"]))
        );
        assert_eq!(got.controller_epoch, 0);
        let sold = exits(&w).await;
        assert_eq!(
            sold.iter().map(|e| e.1).collect::<Vec<_>>(),
            vec![qty(&v["expect"]["qty"])]
        );
        // The stop now covers only what the exit does not sell.
        assert_eq!(
            w.count("SELECT desired_protective_qty FROM desk.position_episode")
                .await,
            750
        );
        // One trace line, no generated id in its payload.
        let payload: Value = sqlx::query_scalar(
            "SELECT payload FROM desk.trace_event WHERE event_type = 'operator.command'",
        )
        .fetch_one(&w.owner)
        .await
        .unwrap();
        assert_eq!(
            payload,
            serde_json::json!({"action": "TakeProfitPercent", "status": "Working", "qty": 250})
        );
        send_all(&w, p.epoch).await;
        // Scenario 06's human fills: 100 then 150.
        book(&w, &fill(&sold[0].0, "X1", Side::Sell, 100, 14)).await;
        advance(&w, &p).await;
        assert_eq!(status(&w, &p, "tp-06-key").await, CommandStatus::PartFilled);
        assert!(
            exits(&w).await.len() == 1,
            "the working order still covers the rest"
        );
        book(&w, &fill(&sold[0].0, "X2", Side::Sell, 150, 15)).await;
        advance(&w, &p).await;
        assert_eq!(status(&w, &p, "tp-06-key").await, CommandStatus::Completed);
        assert_eq!(held(&w).await, 750);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_zero_result_is_a_stored_refusal_that_replays(owner: PgPool) {
        let v = operator("zero-result");
        let w = world(owner).await;
        let p = position(&w, 40, qty(&v["held"])).await;
        let mut c = input(
            OperatorAction::TakeProfitPercent,
            qty(&v["held"]),
            "tp-zero-key",
        );
        c.percent_bp = Some(qty(&v["percent_bp"]) as i32);
        let first = submit(&w, &p, c.clone()).await.expect("stored refusal");
        assert_eq!(first.status, CommandStatus::Rejected);
        assert!(first
            .message
            .as_deref()
            .unwrap_or_default()
            .starts_with("ZERO_QUANTITY"));
        assert_eq!(first.accepted_start_qty, None);
        assert_eq!(submit(&w, &p, c).await.expect("replay"), first);
        assert!(exits(&w).await.is_empty());
    }

    /// Scenario 16a: after acceptance at 1,000 / 750, the operator's order sells 100 and then ends;
    /// held 900 with nothing pending sells exactly 150 more.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn scenario_16a_re_drive_sells_only_down_to_the_residual(owner: PgPool) {
        let v = operator("16a");
        let w = world(owner).await;
        let start = qty(&v["accepted_start"]);
        let p = position(&w, start, start).await;
        let mut c = input(OperatorAction::TakeProfitQty, start, "tp-16a-key");
        c.quantity = Some(start - qty(&v["desired_residual"]));
        submit(&w, &p, c).await.expect("accepted");
        send_all(&w, p.epoch).await;
        let first = exits(&w).await[0].0.clone();
        book(
            &w,
            &fill(&first, "X1", Side::Sell, start - qty(&v["held_now"]), 14),
        )
        .await;
        // The venue ends the rest of the order unfilled.
        sqlx::query("UPDATE desk.order_intent SET state = 'canceled', leaves_qty = 0 WHERE client_order_id = $1")
        .bind(&first)
        .execute(&w.owner)
        .await
        .unwrap();
        assert_eq!(held(&w).await, qty(&v["held_now"]));
        assert_eq!(advance(&w, &p).await, 1);
        let all = exits(&w).await;
        assert_eq!(all.last().unwrap().1, qty(&v["expect"]["sell"]));
        // A second pass with that order working adds nothing.
        assert_eq!(advance(&w, &p).await, 0);
    }

    /// Scenario 16b: an agent exit and the operator's order bring the holding to 700, below the
    /// residual: the command completes and nothing more is sold.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn scenario_16b_below_the_residual_completes(owner: PgPool) {
        let v = operator("16b");
        let w = world(owner).await;
        let start = qty(&v["accepted_start"]);
        let p = position(&w, start, start).await;
        let mut c = input(OperatorAction::TakeProfitQty, start, "tp-16b-key");
        c.quantity = Some(start - qty(&v["desired_residual"]));
        submit(&w, &p, c).await.expect("accepted");
        let api = role_pool(&w.owner, "desk_api").await;
        agent_exit::request(&api, w.tenant(), p.run.id, 50, "monitor exit", at(13))
            .await
            .expect("agent exit");
        send_all(&w, p.epoch).await;
        let all = exits(&w).await;
        assert_eq!(all.iter().map(|e| e.1).collect::<Vec<_>>(), vec![250, 50]);
        book(&w, &fill(&all[0].0, "X1", Side::Sell, 250, 14)).await;
        book(&w, &fill(&all[1].0, "X2", Side::Sell, 50, 14)).await;
        assert_eq!(held(&w).await, qty(&v["expect"]["remaining"]));
        assert_eq!(advance(&w, &p).await, qty(&v["expect"]["sell"]) as usize);
        assert_eq!(status(&w, &p, "tp-16b-key").await, CommandStatus::Completed);
        assert_eq!(exits(&w).await.len(), 2);
    }

    /// Scenario 07 then 10: after a sale of half, CloseAll sells the remaining 500 and completes
    /// once flat; a second CloseAll on the flat episode is `AlreadyFlat` and sells nothing.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn scenario_07_close_all_then_10_already_flat(owner: PgPool) {
        let w = world(owner).await;
        let p = position(&w, 1000, 1000).await;
        let api = role_pool(&w.owner, "desk_api").await;
        agent_exit::request(&api, w.tenant(), p.run.id, 500, "scale out", at(13))
            .await
            .expect("agent exit");
        send_all(&w, p.epoch).await;
        book(&w, &fill(&exits(&w).await[0].0, "X1", Side::Sell, 500, 14)).await;
        supervise(&w, &p.run).await;
        send_all(&w, p.epoch).await;
        let got = submit(&w, &p, input(OperatorAction::CloseAll, 500, "close-07-key"))
            .await
            .expect("close");
        assert_eq!(
            (got.status, got.accepted_start_qty, got.desired_residual_qty),
            (CommandStatus::Working, Some(500), Some(0))
        );
        send_all(&w, p.epoch).await;
        let all = exits(&w).await;
        assert_eq!(all.last().unwrap().1, 500);
        book(&w, &fill(&all.last().unwrap().0, "X2", Side::Sell, 500, 15)).await;
        supervise(&w, &p.run).await;
        advance(&w, &p).await;
        assert_eq!(
            status(&w, &p, "close-07-key").await,
            CommandStatus::Completed
        );
        assert_eq!(held(&w).await, 0);
        // Scenario 10.
        let v = operator("10");
        let flat = submit(
            &w,
            &p,
            input(OperatorAction::CloseAll, qty(&v["held"]), "close-10-key"),
        )
        .await
        .expect("flat");
        assert_eq!(flat.status, CommandStatus::AlreadyFlat);
        assert_eq!(exits(&w).await.len(), 2, "nothing more is sold");
    }

    /// Scenario 17: CloseAll during a partial entry cancels the entry and sells what is held; a
    /// late entry fill is sold on the next pass; flat only once the entry has ended.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn scenario_17_close_during_a_partial_entry(owner: PgPool) {
        let v = operator("17");
        let w = world(owner).await;
        let late = qty(&v["late_entry_fill"]);
        let p = position(&w, qty(&v["held"]) + late, qty(&v["held"])).await;
        let got = submit(
            &w,
            &p,
            input(OperatorAction::CloseAll, qty(&v["held"]), "close-17-key"),
        )
        .await
        .expect("close");
        assert_eq!(got.status, CommandStatus::Working);
        assert_eq!(
            w.text("SELECT state FROM desk.order_intent WHERE kind = 'entry'")
                .await,
            "cancel_pending"
        );
        assert_eq!(
            exits(&w).await.iter().map(|e| e.1).collect::<Vec<_>>(),
            vec![400]
        );
        send_all(&w, p.epoch).await;
        // The cancel crosses a late fill of the last 100.
        book(&w, &fill(&p.entry, "E2", Side::Buy, late, 14)).await;
        book(&w, &fill(&exits(&w).await[0].0, "X1", Side::Sell, 400, 14)).await;
        assert_eq!(held(&w).await, late);
        assert_eq!(advance(&w, &p).await, 1);
        let all = exits(&w).await;
        assert_eq!(all.last().unwrap().1, late);
        send_all(&w, p.epoch).await;
        book(
            &w,
            &fill(&all.last().unwrap().0, "X2", Side::Sell, late, 15),
        )
        .await;
        advance(&w, &p).await;
        let total: i64 = w
            .count("SELECT sum(filled_qty)::bigint FROM desk.order_intent WHERE kind = 'exit'")
            .await;
        assert_eq!(total, qty(&v["expect"]["total_sold"]));
        assert_eq!(held(&w).await, 0);
        assert_eq!(
            status(&w, &p, "close-17-key").await,
            CommandStatus::Completed
        );
    }

    /// Scenario 18: the same key and body returns the same receipt and adds no order; the same key
    /// with another body is 409 IDEMPOTENCY_CONFLICT.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn scenario_18_same_key_twice(owner: PgPool) {
        let v = operator("18");
        let w = world(owner).await;
        let p = position(&w, qty(&v["held"]), qty(&v["held"])).await;
        let c = input(OperatorAction::CloseAll, qty(&v["held"]), "close-18-key");
        let first = submit(&w, &p, c.clone()).await.expect("close");
        let orders = w.count("SELECT count(*) FROM desk.order_intent").await;
        let again = submit(&w, &p, c.clone()).await.expect("repeat");
        assert_eq!(again, first);
        assert_eq!(
            w.count("SELECT count(*) FROM desk.order_intent").await,
            orders
        );
        let mut other = c;
        other.request_hash = "h-other".into();
        let err = submit(&w, &p, other).await.unwrap_err();
        assert!(
            matches!(&err, StorageError::Api(e) if e.code == ErrorCode::IdempotencyConflict),
            "{err:?}"
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_stale_held_quantity_is_409_with_a_fresh_preview(owner: PgPool) {
        let w = world(owner).await;
        let p = position(&w, 40, 40).await;
        let err = submit(&w, &p, input(OperatorAction::CloseAll, 39, "stale-key-1"))
            .await
            .unwrap_err();
        let StorageError::Api(e) = err else {
            panic!("{err:?}")
        };
        assert_eq!(e.code, ErrorCode::Conflict);
        let current = e.current.expect("preview");
        assert_eq!(current["held_qty"], 40);
        assert_eq!(current["controller"], "agent");
        assert_eq!(
            w.count("SELECT count(*) FROM desk.position_command").await,
            0
        );
    }

    /// TakeControl: epoch +1, a later agent exit is refused, a command of the older epoch is no
    /// longer re-driven, and the supervisor's stop and time stop still fire. ResumeAuto hands back.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn take_control_refuses_agent_exits_but_not_the_supervisor(owner: PgPool) {
        let w = world(owner).await;
        let p = position(&w, 40, 40).await;
        let mut tp = input(OperatorAction::TakeProfitQty, 40, "tp-old-epoch");
        tp.quantity = Some(10);
        submit(&w, &p, tp).await.expect("take profit");
        let got = submit(
            &w,
            &p,
            input(OperatorAction::TakeControl, 40, "control-key"),
        )
        .await
        .expect("control");
        assert_eq!(
            (got.status, got.controller_epoch, got.remainder_owner),
            (CommandStatus::Completed, 1, Controller::Human)
        );
        assert_eq!(
            w.text("SELECT controller||'/'||controller_epoch FROM desk.position_episode")
                .await,
            "human/1"
        );
        let api = role_pool(&w.owner, "desk_api").await;
        let refused = agent_exit::request(&api, w.tenant(), p.run.id, 5, "monitor", at(13))
            .await
            .unwrap_err();
        assert!(
            matches!(&refused, StorageError::Conflict(m) if m.starts_with("HUMAN_CONTROL")),
            "{refused:?}"
        );
        advance(&w, &p).await;
        assert_eq!(status(&w, &p, "tp-old-epoch").await, CommandStatus::Expired);
        // The protective stop still rests, and the time stop still fires at bar 13.
        assert_eq!(
            w.count("SELECT count(*) FROM desk.order_intent WHERE kind = 'protective'")
                .await,
            1
        );
        sqlx::query("UPDATE desk.position_episode SET exit_policy = jsonb_set(exit_policy, '{time_stop_bar}', '13'::jsonb)")
        .execute(&w.owner)
        .await
        .unwrap();
        sqlx::query("UPDATE desk.run_clock SET bar = 13")
            .execute(&w.owner)
            .await
            .unwrap();
        let before = exits(&w).await.len();
        storage::positions::supervise(&w.pool, w.tenant(), p.run.id, Some(13))
            .await
            .expect("supervise");
        assert_eq!(
            exits(&w).await.len(),
            before + 1,
            "the time stop fired under human control"
        );
        let back = submit(&w, &p, input(OperatorAction::ResumeAuto, 40, "resume-key"))
            .await
            .expect("resume");
        assert_eq!(
            (back.controller_epoch, back.remainder_owner),
            (2, Controller::Agent)
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_live_episode_is_403_and_writes_nothing(owner: PgPool) {
        let w = world(owner).await;
        let episode = Uuid::new_v4();
        sqlx::query(
        "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment, mandate_id,
            run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
            desired_protective_qty, confirmed_protective_qty, state, opened_at)
         VALUES ($1,$2,$3,'live',$4,$5,'SYN:KITE','event-continuation@6','{}',10,10,0,'open',now())",
    )
    .bind(w.tenant().as_uuid())
    .bind(episode)
    .bind(w.seed.ids.live_account.as_uuid())
    .bind(w.seed.ids.mandate.as_uuid())
    .bind(Uuid::new_v4())
    .execute(&w.owner)
    .await
    .expect("live episode");
        let api = role_pool(&w.owner, "desk_api").await;
        let err = commands::submit(
            &api,
            w.tenant(),
            w.seed.ids.user,
            EpisodeId::from_uuid(episode),
            input(OperatorAction::CloseAll, 10, "live-key-1"),
            at(13),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(&err, StorageError::Api(e) if e.code == ErrorCode::LiveDisabled),
            "{err:?}"
        );
        assert_eq!(
            w.count("SELECT count(*) FROM desk.position_command").await,
            0
        );
        assert_eq!(w.count("SELECT count(*) FROM desk.order_intent").await, 0);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn list_is_newest_first_and_tenant_scoped(owner: PgPool) {
        let w = world(owner).await;
        let p = position(&w, 40, 40).await;
        submit(&w, &p, input(OperatorAction::TakeControl, 40, "list-key-1"))
            .await
            .unwrap();
        submit(&w, &p, input(OperatorAction::ResumeAuto, 40, "list-key-2"))
            .await
            .unwrap();
        let api = role_pool(&w.owner, "desk_api").await;
        let items = commands::list(&api, w.tenant(), p.episode).await.unwrap();
        assert_eq!(
            items.iter().map(|r| r.action).collect::<Vec<_>>(),
            vec![OperatorAction::ResumeAuto, OperatorAction::TakeControl]
        );
        let other = storage::testkit::second_tenant(&w.owner).await;
        let none = commands::list(&api, other.ids.tenant, p.episode).await;
        assert!(matches!(none, Err(StorageError::NotFound(_))), "{none:?}");
    }
}
