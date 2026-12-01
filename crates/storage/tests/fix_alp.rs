//! Fix batch ALP: approval stamps the account's venue (CA-01) and the Alpaca symbol map (CA-02).
#[path = "b1/support.rs"]
mod support;

use domain::enums::{Environment, FixtureId, RunVariant};
use domain::ids::RunId;
use domain::time::SystemClock;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::admission::{accept, ApproveInput};
use storage::decisions::{self, PrincipalCtx, SubmitContext};
use storage::research::{self, ResearchData};
use storage::testkit::role_pool;
use storage::{connections, tx, StorageError};
use support::*;

async fn execute(w: &World, sql: &str) {
    sqlx::query(sql).execute(&w.owner).await.expect(sql);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_symbol_map_is_read_from_the_alpaca_connection(owner: PgPool) {
    let w = world(owner).await;
    let read = || async {
        let mut t = tx::scoped_read(&w.pool, w.tenant()).await.expect("tx");
        connections::alpaca_symbol_map(&mut t, w.account(), World::ENV).await
    };
    assert!(read().await.expect("no map").is_empty());

    execute(
        &w,
        r#"UPDATE desk.broker_connection SET config = '{"symbol_map":{"SYN:KITE":"AAPL"}}'
            WHERE broker = 'alpaca'"#,
    )
    .await;
    assert_eq!(
        read().await.expect("map"),
        [("SYN:KITE".to_string(), "AAPL".to_string())].into()
    );

    // A map that cannot be understood is an error, never silently empty.
    for bad in [r#"["AAPL"]"#, r#"{"SYN:KITE":7}"#, r#"{"SYN:KITE":" "}"#] {
        execute(
            &w,
            &format!(
                "UPDATE desk.broker_connection SET config = '{{\"symbol_map\":{bad}}}'
                  WHERE broker = 'alpaca'"
            ),
        )
        .await;
        let refused = read().await;
        assert!(
            matches!(refused, Err(StorageError::Api(_))),
            "{bad}: {refused:?}"
        );
    }

    execute(
        &w,
        "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE broker = 'alpaca'",
    )
    .await;
    assert!(read().await.expect("withdrawn").is_empty());
}

/// A pending decision of a full-team run on the seeded mandate, submitted as `desk_api`.
async fn pending(w: &World, api: &PgPool) -> ApproveInput {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let data = ResearchData::load(
        &root.join("fixtures"),
        &root.join("strategies"),
        FixtureId::EarningsSession,
    )
    .expect("data");
    let versions: Vec<(String, String)> = data
        .manifests
        .iter()
        .map(|m| (m.strategy_version_id.clone(), m.content_digest.clone()))
        .collect();
    let snapshot = market::freeze(&data.fx, data.fx.decision_cutoff, &versions);
    sqlx::query(
        "INSERT INTO desk.snapshot (snapshot_id, session_id, as_of, manifest, digest)
         VALUES ($1,$2,$3,$4,$5)",
    )
    .bind(&snapshot.snapshot_id)
    .bind(&snapshot.session_id)
    .bind(snapshot.as_of)
    .bind(serde_json::to_value(&snapshot).expect("snapshot"))
    .bind(&snapshot.digest)
    .execute(&w.owner)
    .await
    .expect("snapshot");
    let run = RunId::new_v4();
    sqlx::query(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
           mandate_id, mandate_revision, variant, fixture, trigger, snapshot_id, status,
           profile_pins, idempotency_key, request_hash, created_at)
         VALUES ($1,$2,'R-2001',$3,'paper',$4,1,'full_team','earnings-session','test',$5,
           'Researching','[]','R-2001','h',now())",
    )
    .bind(w.tenant().as_uuid())
    .bind(run.as_uuid())
    .bind(w.account().as_uuid())
    .bind(w.seed.ids.mandate.as_uuid())
    .bind(&snapshot.snapshot_id)
    .execute(&w.owner)
    .await
    .expect("run");
    sqlx::query(
        "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, pace_mode,
           awaiting)
         VALUES ($1,$2,'simulated',$3,'stream','decision')",
    )
    .bind(w.tenant().as_uuid())
    .bind(run.as_uuid())
    .bind(data.fx.session_start)
    .execute(&w.owner)
    .await
    .expect("clock");

    let mut t = tx::scoped_read(api, w.tenant()).await.expect("tx");
    let record = research::run_record(&mut t, run).await.expect("record");
    let mandate = research::mandate_state(&mut t, record.mandate_id, None, Some(run))
        .await
        .expect("mandate");
    drop(t);
    let (screen, ranking, _) = data.rank(&mandate.policy);
    let assessment = research::assess(&data, &screen, &ranking, &mandate, RunVariant::FullTeam)
        .expect("assessment");
    let (_, sizing) = assessment.sizing.expect("sized");
    let selected = ranking.selected.as_ref().expect("selected");
    let manifest = data
        .manifest(&selected.input.strategy_version)
        .expect("manifest");
    let proposal = strategy::build_proposal(&strategy::BaselineContext {
        fx: &data.fx,
        manifest: &manifest,
        ranking: &ranking,
        sizing: &sizing,
        run_id: run,
        account_id: record.account_id,
        mandate_id: record.mandate_id,
        mandate_revision: record.mandate_revision,
        policy_digest: mandate.policy_digest.clone(),
        snapshot: &record.snapshot,
        variant: RunVariant::FullTeam,
        expected_model_cost: data.expected_model_cost(RunVariant::FullTeam),
    })
    .expect("proposal");
    let account_id = proposal.account_id;
    let out = decisions::submit_proposal(
        api,
        w.tenant(),
        run,
        proposal,
        SubmitContext::default(),
        &SystemClock,
    )
    .await
    .expect("submit");
    ApproveInput {
        decision_id: out.decision_id,
        proposal_digest: out.proposal_digest,
        account_id,
        environment: Environment::Paper,
        expires_at: out.expires_at,
        idem_key: "approve-2001".into(),
    }
}

async fn approved_gateway(owner: PgPool, withdraw_simulator: bool) -> String {
    let w = world(owner).await;
    // The seeded simulator connection wins while it stands (SC-3).
    if withdraw_simulator {
        execute(
            &w,
            "UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE broker = 'simulator'",
        )
        .await;
    }
    let api = role_pool(&w.owner, "desk_api").await;
    let input = pending(&w, &api).await;
    // Admission needs the account's writer.
    storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w")
        .await
        .expect("lease");
    let who = PrincipalCtx {
        tenant: w.tenant(),
        user: Some(w.seed.ids.user),
    };
    accept(&api, &who, input, false).await.expect("approve");
    w.text("SELECT gateway FROM desk.order_intent WHERE kind = 'entry'")
        .await
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn approval_on_an_alpaca_connected_account_stamps_alpaca_paper(owner: PgPool) {
    assert_eq!(approved_gateway(owner, true).await, "alpaca_paper");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn approval_with_a_simulator_connection_stays_simulated(owner: PgPool) {
    assert_eq!(approved_gateway(owner, false).await, "simulator");
}
