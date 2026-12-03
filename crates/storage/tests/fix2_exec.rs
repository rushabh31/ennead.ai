//! Fix round 2, FIX2-EXEC (storage side): intent kind and side (V-4), the paper adoption guard
//! (V-6), execution keys (V-5), sells without an episode or beyond the venue's shares (V-3) and a
//! Market position held after the close (V-13).
#[path = "b1/support.rs"]
mod support;

use sqlx::PgPool;
use support::*;
use uuid::Uuid;

/// An order intent of `kind` and `side` on the paper account, inserted as the superuser.
async fn insert_intent(w: &World, run: &Run, kind: &str, side: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let ids = &w.seed.ids;
    sqlx::query(
        "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
           client_order_id, kind, side, order_type, mandate_id, run_id, decision_digest,
           strategy_digest, instrument_id, quantity, limit_usd, fee_cap_usd, expires_at,
           state, filled_qty, leaves_qty, gateway)
         VALUES ($1,$2,'paper',$3,$4,$5,$6,'market',$7,$8,'d','s','SYN:KITE',5,NULL,1,
           now() + interval '1 hour','ready',0,5,'simulator')",
    )
    .bind(ids.tenant.as_uuid())
    .bind(ids.paper_account.as_uuid())
    .bind(id)
    .bind(format!("desk-{}", id.simple()))
    .bind(kind)
    .bind(side)
    .bind(ids.mandate.as_uuid())
    .bind(run.id.as_uuid())
    .execute(&w.owner)
    .await?;
    Ok(id)
}

/// V-4: an entry always buys and every other kind sells, so the worker (kind and side) and the
/// live entry guard (kind) can never read one command differently.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_intent_kind_and_side_always_agree(owner: PgPool) {
    let w = world(owner).await;
    let run = w.run(2001, 11, "approved").await;
    for (kind, side) in [("entry", "sell"), ("exit", "buy"), ("protective", "buy")] {
        let refused = insert_intent(&w, &run, kind, side).await;
        assert!(
            matches!(&refused, Err(sqlx::Error::Database(e)) if e.constraint() == Some("order_intent_kind_side")),
            "{kind} {side}: {refused:?}"
        );
    }
    for (kind, side) in [
        ("exit", "sell"),
        ("flatten", "sell"),
        ("protective", "sell"),
    ] {
        insert_intent(&w, &run, kind, side)
            .await
            .unwrap_or_else(|e| panic!("{kind} {side}: {e}"));
    }
}

/// Withdraws the simulator connection of `tenant` (its paper account now routes to Alpaca) and,
/// when `configured`, saves its Alpaca paper setup draft.
async fn route_paper_to_alpaca(owner: &PgPool, tenant: domain::ids::TenantId, configured: bool) {
    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn'
          WHERE tenant_id = $1 AND broker = 'simulator'",
    )
    .bind(tenant.as_uuid())
    .execute(owner)
    .await
    .unwrap();
    if configured {
        sqlx::query(
            "UPDATE desk.broker_connection SET config = config || '{\"draft\": {}}'::jsonb
              WHERE tenant_id = $1 AND broker = 'alpaca' AND environment = 'paper'",
        )
        .bind(tenant.as_uuid())
        .execute(owner)
        .await
        .unwrap();
    }
}

const PAPER_REF: &str = "904837e3-3b76-47ec-b432-046db621571b";

/// V-6: the operator's paper account is named only on a placeholder whose tenant configured
/// Alpaca paper, only while it is the single routed placeholder, and only with a reference that
/// looks like a venue account id.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_paper_account_is_adopted_only_by_the_one_configured_routed_placeholder(owner: PgPool) {
    use storage::booking::adopt_paper_account;
    let a = world(owner).await;
    let b = storage::testkit::second_tenant(&a.owner).await;
    let pool = a.pool.clone();
    // Tenant b routes to Alpaca paper without ever configuring it: never adopted.
    route_paper_to_alpaca(&a.owner, b.ids.tenant, false).await;
    assert_eq!(adopt_paper_account(&pool, PAPER_REF).await.unwrap(), None);
    // Tenant a configures and routes too: two routed placeholders, nobody can tell whose.
    route_paper_to_alpaca(&a.owner, a.tenant(), true).await;
    assert_eq!(adopt_paper_account(&pool, PAPER_REF).await.unwrap(), None);
    // b goes back to the simulator: a is the single routed placeholder, and configured.
    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'paper_tested'
          WHERE tenant_id = $1 AND broker = 'simulator'",
    )
    .bind(b.ids.tenant.as_uuid())
    .execute(&a.owner)
    .await
    .unwrap();
    for bad in [
        "",
        " ",
        "local:x",
        "pending:y",
        "PA 1",
        "a;b",
        "-x",
        &"x".repeat(65),
    ] {
        assert_eq!(
            adopt_paper_account(&pool, bad).await.unwrap(),
            None,
            "{bad:?}"
        );
    }
    assert_eq!(
        adopt_paper_account(&pool, PAPER_REF).await.unwrap(),
        Some((a.tenant(), a.account()))
    );
    let named: String = sqlx::query_scalar(
        "SELECT external_account_ref FROM desk.broker_connection
          WHERE tenant_id = $1 AND broker = 'alpaca' AND environment = 'paper'",
    )
    .bind(a.tenant().as_uuid())
    .fetch_one(&a.owner)
    .await
    .unwrap();
    assert_eq!(named, PAPER_REF);
}

/// A fill of `entry` keyed `id`, `qty` @ 50.00.
fn own_fill(entry: &Entry, id: &str, qty: i64) -> brokers::BrokerFill {
    brokers::BrokerFill {
        execution_id: id.into(),
        client_order_id: Some(entry.client.clone()),
        side: execution::Side::Buy,
        qty,
        price: dec("50.00"),
        fee: dec("0"),
        venue_time: at(12),
        raw_digest: "sha256:x".into(),
        symbol: Some("KITE".into()),
    }
}

/// V-5: after a replace, an old-keyed execution may belong to the earlier venue order. A new-key
/// fill of the same size and price is then neither discarded (it may be a real second fill) nor
/// booked on a guess (it may be the same one): booking refuses, and the worker leaves it behind a
/// critical break.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_legacy_key_match_after_a_replace_is_never_discarded(owner: PgPool) {
    use storage::booking::{book_execution, BookOutcome};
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
    // The entry was replaced: venue order b now works it.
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
    let book = |fill: brokers::BrokerFill| {
        let w = &w;
        async move { book_execution(&w.pool, w.tenant(), w.account(), World::ENV, &fill, None).await }
    };
    // Order a's 10 shares, booked before the upgrade under the activity id.
    let legacy = own_fill(&entry, "1b2c3d4e-0000-4000-8000-000000000001", 10);
    assert_eq!(book(legacy).await.unwrap(), BookOutcome::Booked);
    // Order b's first 10 shares, same size and price: which one is it?
    let b = own_fill(&entry, "order-b:10", 10);
    let refused = book(b.clone()).await;
    assert!(
        matches!(&refused, Err(storage::StorageError::Conflict(m)) if m.contains("operator")),
        "{refused:?}"
    );
    let filled = w
        .count(&format!(
            "SELECT filled_qty::bigint FROM desk.order_intent WHERE intent_id = '{}'",
            entry.id
        ))
        .await;
    assert_eq!(filled, 10, "neither discarded nor booked twice");
    let inbox = w
        .count("SELECT count(*) FROM desk.inbox WHERE message_key LIKE '%order-b:10'")
        .await;
    assert_eq!(inbox, 0, "not received: the next sync offers it again");
}

/// The writer lease of the paper account (simulator gateway).
async fn lease(w: &World) -> i64 {
    match storage::lease::try_acquire(
        &w.pool,
        w.tenant(),
        w.account(),
        World::ENV,
        "w",
        domain::enums::GatewayKind::Simulator,
    )
    .await
    .unwrap()
    {
        storage::lease::Acquire::Acquired(epoch) => epoch,
        busy => panic!("{busy:?}"),
    }
}

async fn queue(w: &World, intent: Uuid, event: &str) {
    sqlx::query(
        "INSERT INTO desk.outbox (tenant_id, account_id, environment, intent_id, event_type)
         SELECT tenant_id, account_id, environment, intent_id, $2 FROM desk.order_intent
          WHERE intent_id = $1",
    )
    .bind(intent)
    .bind(event)
    .execute(&w.owner)
    .await
    .unwrap();
}

async fn open_episode(w: &World, run: &Run, held: i64) {
    sqlx::query(
        "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
            mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
            desired_protective_qty, confirmed_protective_qty, state, opened_at)
         SELECT tenant_id, gen_random_uuid(), account_id, environment, mandate_id, run_id,
                'SYN:KITE', 'event-continuation@3', '{}', $2, $2, 0, 'open', now()
           FROM desk.workflow_run WHERE run_id = $1",
    )
    .bind(run.id.as_uuid())
    .bind(held)
    .execute(&w.owner)
    .await
    .unwrap();
}

/// V-3: a sell of a run that holds nothing yet (no episode) is not sent: it could only open a
/// short. Once the run holds the shares it goes out.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_sell_without_an_episode_is_frozen(owner: PgPool) {
    let w = world(owner).await;
    let epoch = lease(&w).await;
    let run = w.run(2001, 11, "approved").await;
    let exit = insert_intent(&w, &run, "exit", "sell").await.unwrap();
    queue(&w, exit, "exit.ready").await;
    let claim = || storage::dispatch::claim_next(&w.pool, w.tenant(), w.account(), "w", epoch);
    assert!(claim().await.unwrap().is_none(), "nothing held: not sent");
    open_episode(&w, &run, 5).await;
    let claimed = claim().await.unwrap().expect("held: sent");
    assert_eq!(claimed.intent_id.as_uuid(), exit);
    assert_eq!(claimed.kind, "exit");
}

/// V-3: once the shared-venue comparison has confirmed that the venue holds fewer shares than the
/// books (an open `position_mismatch` break; someone sold by hand), a desk sell asks for at most
/// the venue's shares, and none at all when the venue holds none.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_desk_sell_is_capped_at_the_venues_confirmed_shares(owner: PgPool) {
    let w = world(owner).await;
    let epoch = lease(&w).await;
    let run = w.run(2001, 11, "approved").await;
    open_episode(&w, &run, 5).await;
    let exit = insert_intent(&w, &run, "exit", "sell").await.unwrap();
    queue(&w, exit, "exit.ready").await;
    let compared = |venue: i64| {
        let w = &w;
        async move {
            sqlx::query(
                "INSERT INTO desk.venue_comparison (tenant_id, account_id, environment,
                   broker_cash_baseline, ledger_cash_baseline, cash_baseline_at, pending,
                   compared_at)
                 VALUES ($1, $2, 'paper', 0, 0, now(), $3, now())
                 ON CONFLICT (tenant_id, account_id) DO UPDATE SET pending = excluded.pending",
            )
            .bind(w.tenant().as_uuid())
            .bind(w.account().as_uuid())
            .bind(serde_json::json!({ "positions": {
                "SYN:KITE": { "venue": venue, "desk": 5, "offset": 0 } } }))
            .execute(&w.owner)
            .await
            .unwrap();
        }
    };
    // Seen once only (no break yet): not capped from a reading that may predate a fill.
    compared(0).await;
    sqlx::query(
        "INSERT INTO desk.reconciliation_break
            (tenant_id, break_id, account_id, environment, kind, severity, details)
         VALUES ($1, gen_random_uuid(), $2, 'paper', 'position_mismatch', 'critical',
                 '{\"ref\": \"venue:shared:SYN:KITE\"}')",
    )
    .bind(w.tenant().as_uuid())
    .bind(w.account().as_uuid())
    .execute(&w.owner)
    .await
    .unwrap();
    let claim = || storage::dispatch::claim_next(&w.pool, w.tenant(), w.account(), "w", epoch);
    // Confirmed: the venue holds none, so nothing is sold.
    assert!(
        claim().await.unwrap().is_none(),
        "the venue holds no shares"
    );
    // It holds 3: the exit asks for 3, not 5.
    compared(3).await;
    let claimed = claim().await.unwrap().expect("capped exit");
    assert_eq!(claimed.intent_id.as_uuid(), exit);
    assert_eq!(claimed.request.qty, 3);
}

/// The tenant's Alpaca paper connection with its setup draft saved, as `desk_api`.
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

/// V-11 (lead's request): two tenants switching to the install's one Alpaca paper account at the
/// same instant are serialized inside the switch's own transaction: exactly one succeeds, the
/// other is refused with the clear 409, and only one account routes there.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn concurrent_switches_to_alpaca_paper_admit_one_account(owner: PgPool) {
    use storage::connections::{switch_routing, SwitchInput, ALPACA_PAPER_TAKEN};
    let a = storage::testkit::seeded(&owner).await;
    let b = storage::testkit::second_tenant(&owner).await;
    let api = storage::testkit::role_pool(&owner, "desk_api").await;
    let ca = alpaca_paper_draft(&api, a.ids.tenant).await;
    let cb = alpaca_paper_draft(&api, b.ids.tenant).await;
    let input = |connection, user, key: &str| SwitchInput {
        connection,
        reason: "Trade the paper account at Alpaca.".into(),
        user,
        idempotency_key: key.into(),
        request_hash: format!("h-{key}"),
        fresh_read: true,
    };
    for round in 0..5 {
        let (ra, rb) = tokio::join!(
            switch_routing(
                &api,
                a.ids.tenant,
                input(
                    ca,
                    a.ids.user,
                    &format!("switch-a-{round}-{}", Uuid::new_v4())
                )
            ),
            switch_routing(
                &api,
                b.ids.tenant,
                input(
                    cb,
                    b.ids.user,
                    &format!("switch-b-{round}-{}", Uuid::new_v4())
                )
            ),
        );
        let refused = |r: &Result<_, storage::StorageError>| matches!(r, Err(storage::StorageError::Api(e)) if e.message == ALPACA_PAPER_TAKEN);
        assert!(
            (ra.is_ok() && refused(&rb)) || (rb.is_ok() && refused(&ra)),
            "round {round}: {ra:?} / {rb:?}"
        );
        let routed: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM desk.broker_connection
              WHERE broker = 'simulator' AND environment = 'paper' AND support_status = 'withdrawn'",
        )
        .fetch_one(&owner)
        .await
        .unwrap();
        assert_eq!(routed, 1, "round {round}");
        // Both back on the simulator for the next round.
        sqlx::query(
            "UPDATE desk.broker_connection SET support_status = 'paper_tested'
              WHERE broker = 'simulator' AND environment = 'paper'",
        )
        .execute(&owner)
        .await
        .unwrap();
    }
}
