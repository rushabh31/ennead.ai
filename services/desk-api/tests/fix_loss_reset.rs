//! `resetLossLimits` through the router as `desk_api`, and a latch kept by a refused approval.
//! Research run harness trimmed from `src/trading/tests.rs`.
use axum::http::{Method, StatusCode};
use desk_api::testkit::TestApp;
use domain::enums::{FixtureId, RunVariant};
use domain::ids::RunId;
use serde_json::{json, Value};
use sqlx::PgPool;
use storage::research::{self, ResearchData};

async fn sql(app: &TestApp, sql: &str) {
    sqlx::raw_sql(sql).execute(&app.pool).await.unwrap();
}

/// A booked broker fee of 150 on the seeded mandate on the fixture's session day.
async fn fee(app: &TestApp) {
    let ids = &app.seeded.ids;
    sql(
        app,
        &format!(
            "BEGIN;
             INSERT INTO desk.journal_transaction (tenant_id, journal_id, account_id, environment,
               source_key, kind, mandate_id, occurred_at)
             VALUES ('{t}', '00000000-0000-4000-8000-0000000fee01', '{a}', 'paper',
               'fee:loss', 'fee', '{m}', '2026-11-20T10:00:00Z');
             INSERT INTO desk.posting (tenant_id, journal_id, line, ledger_account, currency,
               amount, mandate_id)
             VALUES ('{t}', '00000000-0000-4000-8000-0000000fee01', 1, '{fees}', 'USD', 150, '{m}'),
                    ('{t}', '00000000-0000-4000-8000-0000000fee01', 2, '{cash}', 'USD', -150, '{m}');
             COMMIT;",
            t = ids.tenant,
            a = ids.paper_account,
            m = ids.mandate,
            fees = ledger::BROKER_FEES,
            cash = ledger::CASH_TRADE_DATE,
        ),
    )
    .await;
}

fn reset_path(app: &TestApp) -> String {
    format!("/v1/mandates/{}/reset-loss-limits", app.seeded.ids.mandate)
}

async fn reset(app: &TestApp, body: Value, key: &str) -> (StatusCode, Value) {
    app.post(&reset_path(app), body, &[("idempotency-key", key)])
        .await
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn fix_loss_reset_route_checks_its_input(pool: PgPool) {
    let app = TestApp::new(pool).await;
    for body in [
        json!({}),
        json!({ "breakers": [] }),
        json!({ "breakers": ["everything"] }),
        json!({ "breakers": ["drawdown"], "force": true }),
        json!({ "breakers": ["drawdown"], "reason": "" }),
    ] {
        let (status, out) = reset(&app, body.clone(), "reset-0001").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body} {out}");
    }
    let (status, _) = app
        .post(&reset_path(&app), json!({ "breakers": ["drawdown"] }), &[])
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = app
        .post(
            "/v1/mandates/00000000-0000-4000-8000-000000000001/reset-loss-limits",
            json!({ "breakers": ["drawdown"] }),
            &[("idempotency-key", "reset-0002")],
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let res = app
        .send(
            Method::POST,
            &reset_path(&app),
            Some(json!({ "breakers": ["drawdown"] })),
            &[("idempotency-key", "reset-0003")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn fix_loss_reset_route_needs_the_activation_scope(pool: PgPool) {
    let app = TestApp::new(pool).await;
    sql(
        &app,
        "UPDATE desk.session SET scopes = array_remove(scopes, 'mandate:activate')",
    )
    .await;
    let (status, out) = reset(&app, json!({ "breakers": ["drawdown"] }), "reset-0001").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{out}");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn fix_loss_reset_route_is_idempotent(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let body = json!({ "breakers": ["drawdown", "daily_loss"] });
    let (status, first) = reset(&app, body.clone(), "reset-0001").await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["mandate_id"], json!(app.seeded.ids.mandate));
    assert_eq!(first["breakers"], json!(["daily_loss", "drawdown"]));
    assert_eq!(first["latched"], json!([]));
    assert_eq!(first["reset_by"], json!(app.seeded.ids.user));
    assert!(first["reset_at"].is_string());
    assert_eq!(reset(&app, body, "reset-0001").await, (status, first));
    let (status, out) = reset(&app, json!({ "breakers": ["drawdown"] }), "reset-0001").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(out["code"], "IDEMPOTENCY_CONFLICT");
    let logged: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM desk.activity WHERE message ILIKE '%loss limits reset%'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(logged, 1);
}

/// (decision path, approve body) of a freshly submitted proposal.
async fn pending(app: &TestApp) -> (String, Value) {
    let cfg = desk_api::testkit::test_config("unused");
    let data = ResearchData::load(
        &cfg.fixtures_dir,
        &cfg.strategies_dir,
        FixtureId::EarningsSession,
    )
    .unwrap();
    let versions: Vec<(String, String)> = data
        .manifests
        .iter()
        .map(|m| (m.strategy_version_id.clone(), m.content_digest.clone()))
        .collect();
    let snapshot = market::freeze(&data.fx, data.fx.decision_cutoff, &versions);
    sqlx::query(
        "INSERT INTO desk.snapshot (snapshot_id, session_id, as_of, manifest, digest)
         VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
    )
    .bind(&snapshot.snapshot_id)
    .bind(&snapshot.session_id)
    .bind(snapshot.as_of)
    .bind(serde_json::to_value(&snapshot).unwrap())
    .bind(&snapshot.digest)
    .execute(&app.pool)
    .await
    .unwrap();
    let ids = &app.seeded.ids;
    let run = RunId::new_v4();
    sqlx::query(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
           mandate_id, mandate_revision, variant, fixture, trigger, snapshot_id, status,
           profile_pins, idempotency_key, request_hash, created_at)
         VALUES ($1,$2,'R-2001',$3,'paper',$4,1,'full_team','earnings-session','test',$5,
           'Researching','[]','loss-run','h',now())",
    )
    .bind(ids.tenant.as_uuid())
    .bind(run.as_uuid())
    .bind(ids.paper_account.as_uuid())
    .bind(ids.mandate.as_uuid())
    .bind(&snapshot.snapshot_id)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, pace_mode,
           awaiting)
         VALUES ($1,$2,'simulated',$3,'stream','decision')",
    )
    .bind(ids.tenant.as_uuid())
    .bind(run.as_uuid())
    .bind(data.fx.session_start)
    .execute(&app.pool)
    .await
    .unwrap();
    let mut t = storage::tx::scoped_read(&app.api_pool, ids.tenant)
        .await
        .unwrap();
    let m = research::mandate_state(&mut t, ids.mandate, None, Some(run))
        .await
        .unwrap();
    let (screen, ranking, _) = data.rank(&m.policy);
    let assessment = research::assess(&data, &screen, &ranking, &m, RunVariant::FullTeam).unwrap();
    let (_, sizing) = assessment.sizing.expect("sized");
    let manifest = data
        .manifest(&ranking.selected.as_ref().unwrap().input.strategy_version)
        .unwrap();
    let proposal = strategy::build_proposal(&strategy::BaselineContext {
        fx: &data.fx,
        manifest: &manifest,
        ranking: &ranking,
        sizing: &sizing,
        run_id: run,
        account_id: ids.paper_account,
        mandate_id: ids.mandate,
        mandate_revision: 1,
        policy_digest: m.policy_digest.clone(),
        snapshot: &snapshot,
        variant: RunVariant::FullTeam,
        expected_model_cost: data.expected_model_cost(RunVariant::FullTeam),
    })
    .unwrap();
    let (status, out) = app
        .internal_post(
            &format!("/internal/v1/runs/{run}/proposals"),
            json!({ "proposal": proposal, "sizing_id": "s", "ranking_id": "r" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{out}");
    let path = format!("/v1/decisions/{}", out["decision_id"].as_str().unwrap());
    let body = json!({
        "proposal_digest": out["proposal_digest"], "account_id": proposal.account_id,
        "environment": "paper", "expires_at": out["expires_at"],
    });
    (path, body)
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn fix_loss_a_refused_approval_keeps_the_drawdown_latch_until_reset(pool: PgPool) {
    const DRAWDOWN: &str = "Drawdown limit reached. New entries are blocked.";
    let app = TestApp::new(pool).await;
    let (path, body) = pending(&app).await;
    // #10 (2026-12-03): a drawdown past half its limit halves the planned loss the entry gates
    // use, and LOSS_LIMIT is checked before DRAWDOWN_LIMIT. Doubling the configured planned loss
    // keeps the halved one at the proposal's own, so the drawdown latch is what refuses.
    sql(
        &app,
        "UPDATE desk.mandate_version SET daily_loss_usd = 1000,
           planned_loss_usd = 2 * planned_loss_usd,
           stress_limit_usd = greatest(stress_limit_usd, 2 * planned_loss_usd),
           policy = policy || '{\"drawdown_limit\":\"100.00\"}'",
    )
    .await;
    fee(&app).await;
    let approve = format!("{path}/approve");
    let (_, out) = app
        .post(
            &approve,
            body.clone(),
            &[("idempotency-key", "approve-0001")],
        )
        .await;
    assert_eq!(out["message"], DRAWDOWN, "{out}");

    // The limit no longer being reached does not clear the stored latch.
    sql(
        &app,
        "UPDATE desk.mandate_version
            SET policy = policy || '{\"drawdown_limit\":\"1000.00\"}'",
    )
    .await;
    let (_, out) = app
        .post(
            &approve,
            body.clone(),
            &[("idempotency-key", "approve-0002")],
        )
        .await;
    assert_eq!(out["message"], DRAWDOWN, "{out}");

    let (status, out) = reset(&app, json!({ "breakers": ["drawdown"] }), "reset-0001").await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["latched"], json!([]));
    let (status, out) = app
        .post(&approve, body, &[("idempotency-key", "approve-0003")])
        .await;
    assert!(status.is_success(), "{status} {out}");
}
