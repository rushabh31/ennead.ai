//! Fix wave batch RRS: node results, role-event audit data and sim-time stamping, on a
//! `desk_api` pool so row-level security is real.
use domain::enums::{FixtureId, PaceMode, RoleKey, RunVariant};
use domain::error::ErrorCode;
use domain::events::{EventEnvelope, TapeDisplay};
use domain::fixture::SessionFixture;
use domain::ids::{MandateId, RunId};
use domain::time::SystemClock;
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::research::{self, EvidenceCitation, RoleAudit, RoleEvent, StartRunInput, ToolCall};
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::{trace, tx, StorageError};

fn repo(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

fn fixture() -> SessionFixture {
    market::load_session(&repo("fixtures/earnings-session")).unwrap()
}

struct World {
    owner: PgPool,
    api: PgPool,
    a: SeededTenant,
    run: RunId,
}

/// The first run's request; `mandate_id` is replaced by the caller.
fn input() -> StartRunInput {
    StartRunInput {
        mandate_id: MandateId::new_v4(),
        fixture: FixtureId::EarningsSession,
        variant: RunVariant::FullTeam,
        pace_mode: PaceMode::Instant,
        trigger: "test".into(),
        seed: 42,
        idempotency_key: "fix-rrs-key".into(),
        request_hash: "h".into(),
        evaluation: None,
    }
}

async fn world(owner: PgPool) -> World {
    let a = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let out = research::start_run(
        &api,
        a.ids.tenant,
        &repo("fixtures"),
        &repo("strategies"),
        StartRunInput {
            mandate_id: a.ids.mandate,
            ..input()
        },
        &SystemClock,
    )
    .await
    .unwrap();
    World {
        owner,
        api,
        a,
        run: out.run_id,
    }
}

fn role_event(run: RunId, role: RoleKey, occurred_at: &str) -> RoleEvent {
    let p = fixture().provider_output(role.key()).unwrap();
    RoleEvent {
        run_id: run,
        role,
        node_id: "collect".into(),
        logical_invocation: format!("{role}:collect:1"),
        attempt: 1,
        lease_epoch: 0,
        input_hash: "sha256:in".into(),
        occurred_at: occurred_at.parse().unwrap(),
        summary: p.summary,
        display: TapeDisplay {
            bar: p.display.bar,
            role: role.index(),
            kind: p.display.kind,
            title: p.display.title,
            detail: p.display.detail,
            qty: 0,
            price: Decimal::ZERO,
        },
        tape: true,
        evidence_refs: if role == RoleKey::NewsAnalyst {
            vec!["E-14@1".into(), "E-14S2@1".into()]
        } else {
            Vec::new()
        },
        strategy_version: None,
        usage_attempt_ids: Vec::new(),
        role_output: json!({ "output": p.output }),
    }
}

async fn append(w: &World, event: RoleEvent, audit: RoleAudit) -> trace::AppendResult {
    research::append_role_event_audited(&w.api, w.a.ids.tenant, event, audit, &repo("fixtures"))
        .await
        .unwrap()
}

async fn events(w: &World) -> Vec<EventEnvelope> {
    let mut t = tx::scoped_read(&w.api, w.a.ids.tenant).await.unwrap();
    trace::list_after(&mut t, w.run, 0, None, 100)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn node_result_reads_the_accepted_attempt_within_the_tenant(owner: PgPool) {
    let w = world(owner).await;
    let key = "news_analyst:collect:1";
    let mut t = tx::scoped_read(&w.api, w.a.ids.tenant).await.unwrap();
    assert!(matches!(
        research::node_result(&mut t, w.run, key).await,
        Err(StorageError::NotFound("node result"))
    ));
    drop(t);

    let event = role_event(w.run, RoleKey::NewsAnalyst, "2031-01-01T00:00:00Z");
    let appended = append(&w, event, RoleAudit::default()).await;
    let mut t = tx::scoped_read(&w.api, w.a.ids.tenant).await.unwrap();
    let found = research::node_result(&mut t, w.run, key).await.unwrap();
    assert_eq!(
        (found.node_id.as_str(), found.attempt, found.status.as_str()),
        ("collect", 1, "accepted")
    );
    assert_eq!(found.result_ref["event_id"], json!(appended.event_id));
    assert_eq!(found.actual_cost_usd, None);
    drop(t);

    let b = second_tenant(&w.owner).await;
    let mut t = tx::scoped_read(&w.api, b.ids.tenant).await.unwrap();
    assert!(matches!(
        research::node_result(&mut t, w.run, key).await,
        Err(StorageError::NotFound("node result"))
    ));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn audit_data_reaches_the_payload_and_replays_once(owner: PgPool) {
    let w = world(owner).await;
    let audit = RoleAudit {
        tool_calls: Some(vec![ToolCall {
            tool: "news.read".into(),
            result_id: None,
            latency_ms: Some(7),
        }]),
        reasoning_tokens: Some(3),
        evidence: Some(vec![EvidenceCitation {
            evidence_ref: "E-14@1".into(),
            publisher: Some("Synthetic Issuer Wire".into()),
            observed_at: None,
        }]),
        parent_event_ids: Vec::new(),
        causation_id: None,
    };
    let event = role_event(w.run, RoleKey::NewsAnalyst, "2031-01-01T00:00:00Z");
    let first = append(&w, event.clone(), audit.clone()).await;
    let again = append(&w, event, audit).await;
    assert!(again.replayed);
    assert_eq!(again.event_id, first.event_id);

    let all = events(&w).await;
    assert_eq!(all.len(), 2);
    let (created, news) = (&all[0], &all[1]);
    assert_eq!(
        news.payload["tool_calls"],
        json!([{"tool": "news.read", "latency_ms": 7}])
    );
    assert_eq!(news.payload["reasoning_tokens"], 3);
    assert_eq!(
        news.payload["evidence"],
        json!([{"ref": "E-14@1", "publisher": "Synthetic Issuer Wire"}])
    );
    // With no upstream role in the trace, the run's creation is the trigger.
    assert_eq!(news.parent_event_ids, [created.event_id.to_string()]);
    assert_eq!(news.causation_id, Some(created.event_id.as_uuid()));
    // Latest cited evidence, not the worker's wall clock.
    assert_eq!(
        research::timestamp(news.occurred_at),
        "2026-11-20T15:09:52Z"
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn wall_clock_runs_keep_the_worker_time(owner: PgPool) {
    let w = world(owner).await;
    sqlx::query("UPDATE desk.run_clock SET clock_kind = 'wall'")
        .execute(&w.owner)
        .await
        .unwrap();
    let event = role_event(w.run, RoleKey::NewsAnalyst, "2026-12-01T12:00:00Z");
    append(&w, event, RoleAudit::default()).await;
    assert_eq!(
        research::timestamp(events(&w).await[1].occurred_at),
        "2026-12-01T12:00:00Z"
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn selection_and_fallback_routes_come_from_stored_rows(owner: PgPool) {
    let w = world(owner).await;
    sqlx::query(
        "UPDATE desk.model_profile_version SET fallback_provider_id = provider_id
          WHERE role = 'coordinator'",
    )
    .execute(&w.owner)
    .await
    .unwrap();
    let mut t = tx::scoped_read(&w.api, w.a.ids.tenant).await.unwrap();
    assert_eq!(
        research::selected_strategy_version(&mut t, w.run)
            .await
            .unwrap()
            .as_deref(),
        Some("event-continuation@3")
    );
    let run = research::run_record(&mut t, w.run).await.unwrap();
    let profiles = research::pinned_profiles(&mut t, &run.profile_pins)
        .await
        .unwrap();
    let route = &profiles[0]["fallback_routes"][0];
    assert_eq!(route["endpoint"], profiles[0]["endpoint"]);
    assert_eq!(route["provider_type"], profiles[0]["provider"]);
    assert_eq!(profiles[1]["fallback_routes"], json!([]));
}

async fn start(w: &World, variant: RunVariant, key: &str) -> Result<(), StorageError> {
    research::start_run(
        &w.api,
        w.a.ids.tenant,
        &repo("fixtures"),
        &repo("strategies"),
        StartRunInput {
            mandate_id: w.a.ids.mandate,
            variant,
            idempotency_key: key.into(),
            ..input()
        },
        &SystemClock,
    )
    .await
    .map(|_| ())
}

fn refused(result: Result<(), StorageError>) -> bool {
    matches!(result, Err(StorageError::Api(e)) if e.code == ErrorCode::ProfileRevoked)
}

async fn runs(w: &World) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM desk.workflow_run")
        .fetch_one(&w.owner)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_revoked_required_role_refuses_new_runs(owner: PgPool) {
    let w = world(owner).await;
    sqlx::query(
        "UPDATE desk.model_profile_version SET status = 'revoked' WHERE role = 'challenger'",
    )
    .execute(&w.owner)
    .await
    .unwrap();
    assert!(refused(start(&w, RunVariant::FullTeam, "revoked-1").await));
    assert_eq!(runs(&w).await, 1);
    // An accepted request replays; variants that never invoke the role still start.
    start(&w, RunVariant::FullTeam, "fix-rrs-key")
        .await
        .unwrap();
    start(&w, RunVariant::Baseline, "revoked-2").await.unwrap();
    start(&w, RunVariant::NewsAnalyst, "revoked-3")
        .await
        .unwrap();
    assert_eq!(runs(&w).await, 3);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_disabled_provider_refuses_new_runs(owner: PgPool) {
    let w = world(owner).await;
    sqlx::query("UPDATE desk.model_provider SET disabled_at = now(), disabled_reason = 'test'")
        .execute(&w.owner)
        .await
        .unwrap();
    assert!(refused(
        start(&w, RunVariant::NewsAnalyst, "disabled-1").await
    ));
    assert_eq!(runs(&w).await, 1);
    start(&w, RunVariant::Baseline, "disabled-2").await.unwrap();
}

/// A replay must never send an order to a venue outside the desk.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_replay_is_refused_unless_the_account_routes_to_the_simulator(owner: PgPool) {
    let w = world(owner).await;
    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE broker = 'simulator'",
    )
    .execute(&w.owner)
    .await
    .unwrap();
    let before = runs(&w).await;
    let result = research::start_run(
        &w.api,
        w.a.ids.tenant,
        &repo("fixtures"),
        &repo("strategies"),
        StartRunInput {
            mandate_id: w.a.ids.mandate,
            trigger: "replay".into(),
            idempotency_key: "replay-shared".into(),
            ..input()
        },
        &SystemClock,
    )
    .await;
    assert!(
        matches!(&result, Err(StorageError::Api(e)) if e.code == ErrorCode::PolicyRejected),
        "{result:?}"
    );
    assert_eq!(runs(&w).await, before);
}
