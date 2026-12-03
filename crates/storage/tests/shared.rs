//! Wave 0 storage primitives. Every test gets a fresh database; roles come from scripts/dev-db.sh.
use chrono::{TimeZone, Utc};
use domain::enums::{Environment, TapeKind};
use domain::events::{EventType, TapeDisplay};
use domain::ids::{RunId, TenantId};
use serde_json::json;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::idempotency::{self, Lookup};
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::trace::{self, NewEvent};
use storage::{error::StorageError, tx};
use uuid::Uuid;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

async fn count(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

/// Inserts a minimal run + clock for the tenant's seeded mandate.
async fn insert_run(owner: &PgPool, t: &SeededTenant, bar: i32, pace_mode: &str) -> RunId {
    let run = RunId::new_v4();
    let mut tx = tx::scoped(owner, t.ids.tenant).await.unwrap();
    sqlx::query(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment, mandate_id,
           mandate_revision, variant, fixture, trigger, status, profile_pins, idempotency_key, request_hash, created_at)
         VALUES ($1,$2,'R-2000',$3,'paper',$4,1,'full_team','earnings-session','manual','Researching','[]',$5,'h',now())",
    )
    .bind(t.ids.tenant.as_uuid())
    .bind(run.as_uuid())
    .bind(t.ids.paper_account.as_uuid())
    .bind(t.ids.mandate.as_uuid())
    .bind(run.to_string())
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar, pace_mode)
         VALUES ($1,$2,'simulated','2026-11-20T15:00:00Z',$3,$4)",
    )
    .bind(t.ids.tenant.as_uuid())
    .bind(run.as_uuid())
    .bind(bar)
    .bind(pace_mode)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    run
}

fn event(t: &SeededTenant, run: RunId, key: &str, tape_bar: Option<u32>) -> NewEvent {
    NewEvent {
        run_id: run,
        account_id: t.ids.paper_account,
        environment: Environment::Paper,
        decision_id: None,
        event_type: EventType::SnapshotPinned,
        producer: "market.resolve".into(),
        producer_key: key.into(),
        occurred_at: Utc.with_ymd_and_hms(2026, 11, 20, 15, 2, 0).unwrap(),
        parent_event_ids: vec!["a".into()],
        causation_id: None,
        strategy_version: Some("event-continuation@3".into()),
        evidence_refs: vec!["E-14@1".into()],
        summary: "Pinned.".into(),
        payload: json!({"k":"v"}),
        display: tape_bar.map(|bar| TapeDisplay {
            bar,
            role: 0,
            kind: TapeKind::Observe,
            title: format!("Title {key}"),
            detail: "Detail".into(),
            qty: 0,
            price: "50.05".parse().unwrap(),
        }),
        tape: tape_bar.is_some(),
    }
}

async fn append(pool: &PgPool, tenant: TenantId, ev: NewEvent) -> trace::AppendResult {
    let mut tx = tx::scoped(pool, tenant).await.unwrap();
    let r = trace::append(&mut tx, tenant, ev).await.unwrap();
    tx.commit().await.unwrap();
    r
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn migrations_apply_and_connect_works(pool: PgPool) {
    assert!(
        count(
            &pool,
            "SELECT count(*) FROM pg_tables WHERE schemaname='desk'"
        )
        .await
            >= 50
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn seed_workspace_creates_exactly_the_listed_rows(pool: PgPool) {
    let fixtures = root().join("fixtures");
    storage::reference::load(&pool, &fixtures, &root().join("strategies"))
        .await
        .unwrap();
    let ids = storage::seed::seed_workspace(&pool, &fixtures)
        .await
        .unwrap();
    assert_eq!(
        ids.tenant.to_string(),
        "00000000-0000-4000-8000-000000000001"
    );
    assert_eq!(ids.user.to_string(), "00000000-0000-4000-8000-000000000003");
    assert_eq!(
        ids.paper_account.to_string(),
        "00000000-0000-4000-8000-000000000002"
    );
    assert_eq!(
        ids.live_account.to_string(),
        "00000000-0000-4000-8000-000000000004"
    );
    assert_eq!(
        ids.mandate.to_string(),
        "00000000-0000-4000-8000-000000000010"
    );
    assert_eq!(ids.providers.len(), 6);
    // Idempotent: same ids, no new rows.
    assert_eq!(
        storage::seed::seed_workspace(&pool, &fixtures)
            .await
            .unwrap(),
        ids
    );

    for (table, n) in [
        ("tenant", 1),
        ("app_user", 1),
        ("membership", 1),
        ("session", 0),
        ("setup_token", 0),
        ("account", 2),
        ("workspace_preferences", 1),
        ("run_display_seq", 1),
        ("mandate", 1),
        ("mandate_version", 1),
        ("mandate_allocation", 1),
        ("model_provider", 6),
        ("model_profile_version", 9),
        ("prompt_version", 9),
        ("broker_connection", 3),
        ("activity", 0),
        ("usage_budget", 0),
        ("workflow_run", 0),
    ] {
        assert_eq!(
            count(&pool, &format!("SELECT count(*) FROM desk.{table}")).await,
            n,
            "{table}"
        );
    }
    assert_eq!(
        count(&pool, "SELECT next_number FROM desk.run_display_seq").await,
        1042
    );
    assert_eq!(count(&pool, "SELECT count(*) FROM desk.account WHERE environment='paper' AND writer_epoch=1
        AND available_usd=25884.60 AND opening_cash_usd=25884.60 AND reserved_usd=0 AND entry_enabled").await, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM desk.account WHERE environment='live' AND NOT entry_enabled
        AND available_usd=0 AND live_disabled_reason='Live trading is turned off by the operator. Nothing can be sent to a live broker.'").await, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM desk.mandate_allocation WHERE available_usd=2050 AND reserved_usd=0").await, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM desk.mandate m JOIN desk.mandate_version v USING (tenant_id, mandate_id)
        WHERE m.active_revision=1 AND v.status='active' AND v.name='Event-driven equities' AND v.authority='review'
        AND v.capital_usd=2050 AND v.planned_loss_usd=25 AND v.stress_limit_usd=55 AND v.daily_loss_usd=100
        AND v.daily_model_budget_usd=3 AND v.strategy_version_ids = ARRAY['event-continuation@3']").await, 1);
    let assigned: Vec<(String, i64)> = sqlx::query_as(
        "SELECT p.name, count(m.role) FROM desk.model_provider p LEFT JOIN desk.model_profile_version m
           ON m.provider_id=p.provider_id AND m.status='published' GROUP BY p.name, p.sort_order ORDER BY p.sort_order",
    ).fetch_all(&pool).await.unwrap();
    let expect = [
        ("OpenAI fixture", 3),
        ("Anthropic fixture", 1),
        ("Google fixture", 1),
        ("OpenRouter fixture", 1),
        ("Ollama fixture", 2),
        ("Groq fixture", 1),
    ];
    assert_eq!(assigned, expect.map(|(n, c)| (n.to_string(), c as i64)));
    let statuses: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT broker, environment::text, support_status FROM desk.broker_connection ORDER BY broker",
    ).fetch_all(&pool).await.unwrap();
    assert_eq!(
        statuses,
        [
            ("alpaca", "paper", "proposed"),
            ("robinhood_mcp", "live", "proposed"),
            ("simulator", "paper", "paper_tested")
        ]
        .map(|(a, b, c)| (a.into(), b.into(), c.into()))
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn reference_load_is_idempotent(pool: PgPool) {
    let (f, s) = (root().join("fixtures"), root().join("strategies"));
    let first = storage::reference::load(&pool, &f, &s).await.unwrap();
    // Four fixture versions (event-continuation@5 since Ennead_8) plus the four market-only
    // versions (strategies/market/, BE-STRAT; event-continuation@6 since Ennead_8) plus the seven
    // TA-library Market versions (ema-crossover ... squeeze-breakout), plus each finding-edge
    // version once its slice (S1, S2, SW1) has written the manifest.
    let pending = [
        "daily-reversal",
        "gap-drift",
        "intraday-momentum",
        "news-reaction",
        "relative-strength",
    ]
    .iter()
    .filter(|d| s.join("market").join(d).join("manifest.json").exists())
    .count();
    let versions = 15 + pending as i64;
    assert_eq!(first.strategies as i64, versions);
    assert_eq!(first.evidence, 5);
    // 24 marks per fixture session (earnings, earnings-session-t2, wide-spread).
    assert_eq!(first.marks, 72);
    let again = storage::reference::load(&pool, &f, &s).await.unwrap();
    assert_eq!((again.strategies, again.evidence, again.marks), (0, 0, 0));
    assert_eq!(
        count(&pool, "SELECT count(*) FROM desk.strategy_version").await,
        versions
    );
    let fixture_only = format!(
        "SELECT count(*) FROM desk.strategy_version WHERE {}",
        storage::research::FIXTURE_VERSIONS
    );
    assert_eq!(count(&pool, &fixture_only).await, 4);
    assert_eq!(count(&pool, "SELECT count(*) FROM desk.mark WHERE session_id='earnings-session-v1' AND bar=10 AND at='2026-11-20T15:10:00Z'").await, 1);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn sessions_and_setup_tokens_resolve_as_desk_api(pool: PgPool) {
    let t = seeded(&pool).await;
    let api = role_pool(&pool, "desk_api").await;
    let who: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&api)
        .await
        .unwrap();
    assert_eq!(who, "desk_api");
    let hash = domain::digest::sha256_hex(t.token.as_bytes());
    let (tenant, scopes): (Uuid, Vec<String>) =
        sqlx::query_as("SELECT tenant_id, scopes FROM desk.resolve_session($1)")
            .bind(&hash)
            .fetch_one(&api)
            .await
            .unwrap();
    assert_eq!(tenant, t.ids.tenant.as_uuid());
    assert!(scopes.contains(&"trade:approve".to_string()));
    assert_eq!(
        count(
            &pool,
            &format!(
                "SELECT count(*) FROM desk.session WHERE token_sha256='{}'",
                t.token
            )
        )
        .await,
        0,
        "raw token never stored"
    );

    let raw = storage::seed::issue_setup_token(&pool, t.ids.tenant, t.ids.user)
        .await
        .unwrap();
    storage::seed::store_setup_token(&pool, t.ids.tenant, t.ids.user, "fixed-raw")
        .await
        .unwrap();
    storage::seed::store_setup_token(&pool, t.ids.tenant, t.ids.user, "fixed-raw")
        .await
        .unwrap();
    for token in [raw.as_str(), "fixed-raw"] {
        let q = "SELECT tenant_id FROM desk.consume_setup_token($1)";
        let h = domain::digest::sha256_hex(token.as_bytes());
        let first: Option<Uuid> = sqlx::query_scalar(q)
            .bind(&h)
            .fetch_optional(&api)
            .await
            .unwrap();
        assert!(first.is_some());
        let second: Option<Uuid> = sqlx::query_scalar(q)
            .bind(&h)
            .fetch_optional(&api)
            .await
            .unwrap();
        assert!(second.is_none(), "one use");
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn rls_hides_other_tenants_for_desk_api(pool: PgPool) {
    let a = seeded(&pool).await;
    let b = second_tenant(&pool).await;
    assert_ne!(a.ids.tenant, b.ids.tenant);
    let api = role_pool(&pool, "desk_api").await;
    // No tenant set: nothing visible.
    assert_eq!(count(&api, "SELECT count(*) FROM desk.account").await, 0);
    for (me, other) in [(&a, &b), (&b, &a)] {
        let mut tx = tx::scoped(&api, me.ids.tenant).await.unwrap();
        let seen: Vec<Uuid> = sqlx::query_scalar("SELECT DISTINCT tenant_id FROM desk.account")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        assert_eq!(seen, [me.ids.tenant.as_uuid()]);
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.mandate WHERE mandate_id=$1")
            .bind(other.ids.mandate.as_uuid())
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(n, 0);
        // Writing into another tenant is rejected by the policy.
        let write = sqlx::query("INSERT INTO desk.run_display_seq (tenant_id) VALUES ($1)")
            .bind(Uuid::new_v4())
            .execute(&mut *tx)
            .await;
        assert!(write.is_err());
    }
    // The superuser test setup cannot be mistaken for the role pool.
    let mut tx = tx::scoped_read(&api, a.ids.tenant).await.unwrap();
    let iso: String = sqlx::query_scalar("SHOW transaction_isolation")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(iso, "read committed");
    let mut tx = tx::scoped(&api, a.ids.tenant).await.unwrap();
    let iso: String = sqlx::query_scalar("SHOW transaction_isolation")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(iso, "serializable");
    let mut tx = tx::scoped_snapshot(&api, a.ids.tenant).await.unwrap();
    let iso: String = sqlx::query_scalar("SHOW transaction_isolation")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(iso, "repeatable read");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trace_append_is_idempotent_and_ordered(pool: PgPool) {
    let t = seeded(&pool).await;
    let run = insert_run(&pool, &t, 0, "stream").await;
    let api = role_pool(&pool, "desk_api").await;
    let tenant = t.ids.tenant;
    let a = append(&api, tenant, event(&t, run, "one", None)).await;
    let b = append(&api, tenant, event(&t, run, "two", Some(4))).await;
    let again = append(&api, tenant, event(&t, run, "one", None)).await;
    let c = append(&api, tenant, event(&t, run, "three", Some(9))).await;
    assert_eq!((a.seq, b.seq, c.seq), (1, 2, 3));
    assert!(!a.replayed && again.replayed);
    assert_eq!((again.seq, again.event_id), (a.seq, a.event_id));

    let mut tx = tx::scoped_read(&api, tenant).await.unwrap();
    let all = trace::list_after(&mut tx, run, 0, None, 100).await.unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[1].seq, 2);
    assert_eq!(all[1].correlation_id, run.as_uuid());
    assert_eq!(all[1].tenant_id, tenant);
    assert_eq!(all[1].schema_version, 1);
    assert_eq!(all[1].payload, json!({"k":"v"}));
    let d = all[1].display.as_ref().unwrap();
    assert_eq!((d.bar, d.price.to_string().as_str()), (4, "50.05"));
    assert!(all[0].display.is_none() && !all[0].tape);
    // Display gating by visible bar; non-display events are always visible.
    let visible: Vec<i64> = trace::list_after(&mut tx, run, 0, Some(4), 100)
        .await
        .unwrap()
        .iter()
        .map(|e| e.seq)
        .collect();
    assert_eq!(visible, [1, 2]);
    let after: Vec<i64> = trace::list_after(&mut tx, run, 1, None, 1)
        .await
        .unwrap()
        .iter()
        .map(|e| e.seq)
        .collect();
    assert_eq!(after, [2]);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trace_append_unknown_run_is_not_found(pool: PgPool) {
    let t = seeded(&pool).await;
    let mut tx = tx::scoped(&pool, t.ids.tenant).await.unwrap();
    let err = trace::append(&mut tx, t.ids.tenant, event(&t, RunId::new_v4(), "x", None))
        .await
        .unwrap_err();
    assert!(matches!(err, StorageError::NotFound(_)), "{err}");
}

async fn activities(pool: &PgPool) -> Vec<(String, String)> {
    sqlx::query_as("SELECT kind, message FROM desk.activity ORDER BY activity_id")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn tape_activity_is_written_once_when_event_and_bar_meet(pool: PgPool) {
    let t = seeded(&pool).await;
    let run = insert_run(&pool, &t, 4, "stream").await;
    let api = role_pool(&pool, "desk_api").await;
    let tenant = t.ids.tenant;
    append(&api, tenant, event(&t, run, "now", Some(4))).await;
    append(&api, tenant, event(&t, run, "later", Some(6))).await;
    append(&api, tenant, event(&t, run, "plain", None)).await;
    let first = (
        "Paper trace".to_string(),
        "R-2000 · 10:04 ET · Title now".to_string(),
    );
    assert_eq!(activities(&pool).await, std::slice::from_ref(&first));
    for bar in [4, 6] {
        let mut tx = tx::scoped(&api, tenant).await.unwrap();
        trace::activity_for_bar(&mut tx, tenant, run, bar)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    assert_eq!(
        activities(&pool).await,
        std::slice::from_ref(&first),
        "bar 6 not reached yet"
    );
    sqlx::query("UPDATE desk.run_clock SET bar = 6")
        .execute(&pool)
        .await
        .unwrap();
    for _ in 0..2 {
        let mut tx = tx::scoped(&api, tenant).await.unwrap();
        trace::activity_for_bar(&mut tx, tenant, run, 6)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    assert_eq!(
        activities(&pool).await,
        [
            first,
            (
                "Paper trace".into(),
                "R-2000 · 10:06 ET · Title later".into()
            )
        ]
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn seed_pace_suppresses_tape_activity_up_to_bar_10(pool: PgPool) {
    let t = seeded(&pool).await;
    let run = insert_run(&pool, &t, 11, "seed").await;
    append(&pool, t.ids.tenant, event(&t, run, "early", Some(10))).await;
    append(&pool, t.ids.tenant, event(&t, run, "after", Some(11))).await;
    let got = activities(&pool).await;
    assert_eq!(got.len(), 1);
    assert!(got[0].1.ends_with("Title after"));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn idempotency_miss_hit_conflict(pool: PgPool) {
    let t = seeded(&pool).await;
    let api = role_pool(&pool, "desk_api").await;
    let hash = idempotency::request_hash(&json!({"a":1}));
    assert!(hash.starts_with("sha256:"));
    let mut tx = tx::scoped(&api, t.ids.tenant).await.unwrap();
    assert!(matches!(
        idempotency::lookup(&mut tx, "POST /x", "key-0001", &hash)
            .await
            .unwrap(),
        Lookup::Miss
    ));
    idempotency::store(
        &mut tx,
        t.ids.tenant,
        "POST /x",
        "key-0001",
        &hash,
        202,
        &json!({"ok":true}),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut tx = tx::scoped(&api, t.ids.tenant).await.unwrap();
    match idempotency::lookup(&mut tx, "POST /x", "key-0001", &hash)
        .await
        .unwrap()
    {
        Lookup::Hit { status, body } => assert_eq!((status, body), (202, json!({"ok":true}))),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        idempotency::lookup(&mut tx, "POST /x", "key-0001", "sha256:other")
            .await
            .unwrap(),
        Lookup::Conflict
    ));
    assert!(matches!(
        idempotency::lookup(&mut tx, "POST /y", "key-0001", &hash)
            .await
            .unwrap(),
        Lookup::Miss
    ));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn activity_log_writes_row(pool: PgPool) {
    let t = seeded(&pool).await;
    let mut tx = tx::scoped(&pool, t.ids.tenant).await.unwrap();
    storage::activity::log(
        &mut tx,
        t.ids.tenant,
        "Risk",
        "m",
        Utc::now(),
        Some(Environment::Paper),
    )
    .await
    .unwrap();
    storage::activity::log(&mut tx, t.ids.tenant, "Workspace", "n", Utc::now(), None)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(activities(&pool).await.len(), 2);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn with_retry_retries_serialization_failures(pool: PgPool) {
    use std::sync::atomic::{AtomicU32, Ordering};
    let t = seeded(&pool).await;
    let attempts = std::sync::Arc::new(AtomicU32::new(0));
    let seen = attempts.clone();
    let out = tx::with_retry(&pool, t.ids.tenant, move |tx| {
        let seen = seen.clone();
        Box::pin(async move {
            let n = seen.fetch_add(1, Ordering::SeqCst);
            if n < 2 {
                sqlx::query("DO $$ BEGIN RAISE EXCEPTION 'x' USING ERRCODE = '40001'; END $$")
                    .execute(&mut **tx)
                    .await?;
            }
            Ok(n)
        })
    })
    .await
    .unwrap();
    assert_eq!(out, 2);
    // Gives up after the first attempt plus 5 retries.
    attempts.store(0, Ordering::SeqCst);
    let seen = attempts.clone();
    let res: Result<(), _> = tx::with_retry(&pool, t.ids.tenant, move |_| {
        let seen = seen.clone();
        Box::pin(async move {
            seen.fetch_add(1, Ordering::SeqCst);
            Err(StorageError::Retryable("again".into()))
        })
    })
    .await;
    assert!(matches!(res, Err(StorageError::Retryable(_))));
    assert_eq!(attempts.load(Ordering::SeqCst), 6);
}

const RESERVE: &str = "SELECT desk.reserve_entry($1,$2,'paper',$3,$4,$5,'sha256:d','sha256:s','SYN:KITE',40,50.05,1.00,
    clock_timestamp() + interval '1 hour',$6,$7,$8,'simulator')";

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn reserve_entry_happy_path_and_admission_failure(pool: PgPool) {
    let t = seeded(&pool).await;
    let api = role_pool(&pool, "desk_api").await;
    let reserve = |epoch: i64| {
        let (api, t) = (api.clone(), t.ids.clone());
        async move {
            let mut tx = tx::scoped(&api, t.tenant).await.unwrap();
            let intent = Uuid::new_v4();
            sqlx::query(RESERVE)
                .bind(t.tenant.as_uuid())
                .bind(t.paper_account.as_uuid())
                .bind(epoch)
                .bind(intent)
                .bind(intent.to_string())
                .bind(t.mandate.as_uuid())
                .bind(Uuid::new_v4())
                .bind(Uuid::new_v4())
                .execute(&mut *tx)
                .await?;
            tx.commit().await
        }
    };
    reserve(1).await.unwrap();
    assert_eq!(count(&pool, "SELECT count(*) FROM desk.account WHERE environment='paper' AND reserved_usd=2003 AND available_usd=23881.60").await, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM desk.mandate_allocation WHERE reserved_usd=2003 AND available_usd=47").await, 1);
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM desk.outbox WHERE event_type='entry.ready'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM desk.risk_reservation WHERE remaining_usd=2003 AND state='held'"
        )
        .await,
        1
    );
    let stale = reserve(99).await.unwrap_err().to_string();
    assert!(stale.contains("account admission failed"), "{stale}");
    let alloc = reserve(1).await.unwrap_err().to_string();
    assert!(alloc.contains("mandate allocation exceeded"), "{alloc}");
    assert_eq!(
        count(&pool, "SELECT count(*) FROM desk.order_intent").await,
        1
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn unbalanced_journal_is_rejected_at_commit(pool: PgPool) {
    let t = seeded(&pool).await;
    let api = role_pool(&pool, "desk_api").await;
    for (second, ok) in [("-10", true), ("-9", false)] {
        let mut tx = tx::scoped(&api, t.ids.tenant).await.unwrap();
        let journal = Uuid::new_v4();
        sqlx::query("INSERT INTO desk.journal_transaction (tenant_id, journal_id, account_id, environment, source_key, kind, occurred_at)
            VALUES ($1,$2,$3,'paper',$4,'opening',now())")
            .bind(t.ids.tenant.as_uuid()).bind(journal).bind(t.ids.paper_account.as_uuid()).bind(journal.to_string())
            .execute(&mut *tx).await.unwrap();
        for (line, amount) in [(1, "10"), (2, second)] {
            sqlx::query("INSERT INTO desk.posting (tenant_id, journal_id, line, ledger_account, amount) VALUES ($1,$2,$3,'x',$4::numeric)")
                .bind(t.ids.tenant.as_uuid()).bind(journal).bind(line).bind(amount)
                .execute(&mut *tx).await.unwrap();
        }
        let res = tx.commit().await;
        assert_eq!(res.is_ok(), ok, "{res:?}");
        if let Err(e) = res {
            assert!(e.to_string().contains("not balanced"));
        }
    }
}

#[sqlx::test(migrations = false)]
async fn appendix_reference_slice_applies_and_rejects_expired_terms(pool: PgPool) {
    sqlx::raw_sql(include_str!("../../../db/reference/core.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let err = sqlx::query("SELECT desk.reserve_entry($1,$1,'paper',1,$1,'c','d','s','X',1,10,0,clock_timestamp() - interval '1 second')")
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("invalid or expired terms"), "{err}");
}

#[test]
fn storage_errors_map_to_api_errors() {
    use domain::error::{ApiError, ErrorCode};
    let code = |e: StorageError| ApiError::from(e).code;
    assert_eq!(code(StorageError::NotFound("run")), ErrorCode::NotFound);
    assert_eq!(
        code(StorageError::Conflict("x".into())),
        ErrorCode::Conflict
    );
    assert_eq!(code(StorageError::Fenced), ErrorCode::Fenced);
    assert_eq!(
        code(StorageError::Api(ApiError::new(ErrorCode::Paused, "p"))),
        ErrorCode::Paused
    );
    assert_eq!(
        code(StorageError::Retryable("r".into())),
        ErrorCode::Internal
    );
}
