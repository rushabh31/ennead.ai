//! Trading and internal trading handlers, through the router as `desk_api`.
use crate::testkit::TestApp;
use axum::http::{Method, StatusCode};
use domain::enums::{FixtureId, RunVariant};
use domain::ids::RunId;
use domain::proposal::Proposal;
use serde_json::{json, Value};
use sqlx::PgPool;
use storage::research::{self, ResearchData};

/// A run waiting for its decision plus the proposal the research worker would submit.
async fn research_run(app: &TestApp) -> (RunId, Proposal) {
    let cfg = crate::testkit::test_config("unused");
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
           'Researching','[]','trading-run','h',now())",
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
    (run, proposal)
}

async fn submit(app: &TestApp, run: RunId, proposal: &Proposal) -> (StatusCode, Value) {
    app.internal_post(
        &format!("/internal/v1/runs/{run}/proposals"),
        json!({ "proposal": proposal, "sizing_id": "s", "ranking_id": "r" }),
    )
    .await
}

/// (decision path, approve body) of a freshly submitted proposal.
async fn pending(app: &TestApp) -> (String, Value) {
    let (run, proposal) = research_run(app).await;
    let (status, out) = submit(app, run, &proposal).await;
    assert_eq!(status, StatusCode::CREATED, "{out}");
    let path = format!("/v1/decisions/{}", out["decision_id"].as_str().unwrap());
    let body = json!({
        "proposal_digest": out["proposal_digest"], "account_id": proposal.account_id,
        "environment": "paper", "expires_at": out["expires_at"],
    });
    (path, body)
}

fn key(k: &str) -> [(&str, &str); 1] {
    [("idempotency-key", k)]
}

fn keys(v: &Value) -> Vec<&str> {
    v.as_object().unwrap().keys().map(String::as_str).collect()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_submit_get_and_approve(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (path, body) = pending(&app).await;
    let (status, decision) = app.get(&path).await;
    assert_eq!(status, StatusCode::OK, "{decision}");
    assert_eq!(
        keys(&decision),
        [
            "authority",
            "decision_id",
            "effective",
            "expires_at",
            "gate_message",
            "proposal",
            "proposal_digest",
            "review",
            "run_id",
            "status"
        ]
    );
    assert_eq!(decision["status"], "pending_approval");
    assert_eq!(decision["authority"], "approval_required");
    assert_eq!(decision["gate_message"], Value::Null);
    assert_eq!(decision["expires_at"], "2026-11-20T15:11:00Z");
    assert_eq!(
        decision["review"],
        json!({
            "headline": "Buy 40 KITE · Limit $50.05", "mandate_name": "Event-driven equities",
            "cash_reservation": "2003.00", "planned_loss_allowance": "25.00",
            "stop_trigger": "49.50", "modeled_gap_loss": "46.60", "expected_model_cost": "0.84",
        })
    );

    let approve = format!("{path}/approve");
    let (status, _) = app.post(&approve, body.clone(), &[]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "key required");
    let (status, out) = app.post(&approve, body.clone(), &key("approve-0001")).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["disposition"], "approved");
    assert_eq!(out["run_status"], "Accepted");
    assert_eq!(out["replayed"], false);
    let (_, again) = app.post(&approve, body, &key("approve-0001")).await;
    assert_eq!(again["replayed"], true);
    assert_eq!(again["intent_id"], out["intent_id"]);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_approve_maps_live_to_403(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (path, mut body) = pending(&app).await;
    body["environment"] = json!("live");
    body["live_acknowledged"] = json!(true);
    let (status, out) = app
        .post(&format!("{path}/approve"), body, &key("approve-0001"))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(out["code"], "LIVE_DISABLED");
}

/// R1-13: a live approval without the reviewer's acknowledgement is refused 422 before anything
/// else; paper approvals ignore the field.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_a_live_approval_needs_the_acknowledgement(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (path, mut body) = pending(&app).await;
    let paper = body.clone();
    body["environment"] = json!("live");
    for ack in [None, Some(false)] {
        let mut b = body.clone();
        if let Some(a) = ack {
            b["live_acknowledged"] = json!(a);
        }
        let (status, out) = app
            .post(&format!("{path}/approve"), b, &key("approve-ack-0001"))
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{ack:?}: {out}");
        assert_eq!(out["message"], storage::admission::LIVE_ACK_MESSAGE);
    }
    let mut paper = paper;
    paper["live_acknowledged"] = json!(false);
    let (status, out) = app
        .post(&format!("{path}/approve"), paper, &key("approve-ack-0002"))
        .await;
    assert_eq!(status, StatusCode::OK, "{out}");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_decline_accepts_an_absent_body(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (path, _) = pending(&app).await;
    let (status, out) = app
        .request(
            Method::POST,
            &format!("{path}/decline"),
            None,
            &key("decline-0001"),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["disposition"], "declined");
    assert_eq!(out["run_status"], "Declined");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_requote_returns_201_with_a_new_decision(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (path, body) = pending(&app).await;
    let (status, out) = app
        .request(
            Method::POST,
            &format!("{path}/requote"),
            None,
            &key("requote-0001"),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{out}");
    assert_ne!(out["proposal_digest"], body["proposal_digest"]);
    assert_eq!(out["status"], "pending_approval");
    let (_, old) = app.get(&path).await;
    assert_eq!(old["status"], "superseded");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_terms_mismatch_and_foreign_run_are_422(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (run, mut proposal) = research_run(&app).await;
    let (status, out) = submit(&app, RunId::new_v4(), &proposal).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{out}");
    proposal.quantity = 1;
    let (status, out) = submit(&app, run, &proposal).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(out["code"], "VALIDATION");
    assert_eq!(out["next_action"], "abstain");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_abstain_defaults_the_display(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (run, _) = research_run(&app).await;
    let path = format!("/internal/v1/runs/{run}/abstain");
    let (status, _) = app
        .internal_post(&path, json!({ "reason_code": "NOPE", "message": "m" }))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, out) = app
        .internal_post(
            &path,
            json!({ "reason_code": "BUDGET_EXHAUSTED", "message": "Budget exhausted." }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out, json!({ "run_status": "Abstained" }));
    let shown: (i32, i16) = sqlx::query_as(
        "SELECT display_bar, display_role FROM desk.trace_event WHERE event_type = 'run.abstained'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(shown, (6, 2));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_pause_orders_cancel_and_resume(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let account = app.seeded.ids.paper_account;
    let (path, body) = pending(&app).await;
    let (_, approved) = app
        .post(&format!("{path}/approve"), body, &key("approve-0001"))
        .await;
    let intent = approved["intent_id"].as_str().unwrap().to_string();

    let (status, journal) = app.get(&format!("/v1/accounts/{account}/orders")).await;
    assert_eq!(status, StatusCode::OK, "{journal}");
    assert_eq!(
        keys(&journal),
        ["account", "broker_read_at", "items", "open_breaks"]
    );
    assert_eq!(
        journal["account"],
        json!({"paused": false, "pause_epoch": 0, "egress_enabled": true})
    );
    let order = &journal["items"][0]["orders"][0];
    assert_eq!(order["state"], "ready");
    assert_eq!(order["limit_price"], "50.05");
    assert_eq!(order["stop_price"], Value::Null);
    assert_eq!(journal["items"][0]["reservation"]["remaining"], "2003.00");

    let pause = format!("/v1/accounts/{account}/pause");
    let (status, out) = app
        .post(&pause, json!({"reason": "check"}), &key("pause-00001"))
        .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["paused"], true);
    assert_eq!(out["pause_epoch"], 1);
    let (status, _) = app.post(&pause, json!({}), &key("pause-00002")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, out) = app
        .request(
            Method::POST,
            &format!("/v1/orders/{intent}/cancel"),
            None,
            &key("cancel-0001"),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{out}");
    assert_eq!(out["state"], "cancel_pending");

    let (status, out) = app
        .post(
            &format!("/v1/accounts/{account}/resume"),
            json!({"reason": "done"}),
            &key("resume-0001"),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["paused"], false);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_routes_enforce_scopes_and_authentication(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let ids = &app.seeded.ids;
    let token =
        storage::seed::issue_session(&app.pool, ids.tenant, ids.user, &["research:read"], 1)
            .await
            .unwrap();
    let bearer = format!("Bearer {token}");
    let headers = [
        ("authorization", bearer.as_str()),
        ("idempotency-key", "scoped-0001"),
    ];
    let account = ids.paper_account;
    let id = RunId::new_v4();
    let reason = json!({"reason": "x"});
    let approve = json!({
        "proposal_digest": "d", "account_id": account, "environment": "paper",
        "expires_at": "2026-11-20T15:11:00Z",
    });
    for (path, body) in [
        (format!("/v1/decisions/{id}/approve"), approve),
        (format!("/v1/decisions/{id}/decline"), json!({})),
        (format!("/v1/decisions/{id}/requote"), json!({})),
        (format!("/v1/accounts/{account}/pause"), reason.clone()),
        (format!("/v1/accounts/{account}/resume"), reason),
        (format!("/v1/orders/{id}/cancel"), json!({})),
        (format!("/v1/accounts/{account}/flatten/preview"), json!({})),
        (
            format!("/v1/accounts/{account}/flatten"),
            json!({"plan_digest": "d", "reason": "x"}),
        ),
        (format!("/v1/runs/{id}/clock"), json!({"action": "pause"})),
    ] {
        let (status, out) = app.request(Method::POST, &path, Some(body), &headers).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {out}");
    }
    let response = app
        .send(Method::GET, &format!("/v1/decisions/{id}"), None, &[])
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let (status, _) = app.get(&format!("/v1/decisions/{id}")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_clock_requests_are_validated(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (run, _) = research_run(&app).await;
    let path = format!("/v1/runs/{run}/clock");
    for body in [
        json!({"action": "rewind"}),
        json!({"action": "speed", "speed": 3}),
        json!({"action": "pause", "extra": 1}),
        json!({"action": "advance", "bars": 24}),
    ] {
        let (status, out) = app.post(&path, body.clone(), &[]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}: {out}");
    }
    // The seeded owner has no dev:clock scope.
    let (status, _) = app.post(&path, json!({"action": "advance"}), &[]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let unknown = format!("/v1/runs/{}/clock", RunId::new_v4());
    let (status, _) = app.post(&unknown, json!({"action": "pause"}), &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    sqlx::query("UPDATE desk.run_clock SET clock_kind = 'wall'")
        .execute(&app.pool)
        .await
        .unwrap();
    let (status, out) = app.post(&path, json!({"action": "pause"}), &[]).await;
    assert_eq!(status, StatusCode::CONFLICT, "{out}");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_clock_pause_speed_resume_and_advance(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (run, _) = research_run(&app).await;
    let path = format!("/v1/runs/{run}/clock");
    let (status, out) = app.post(&path, json!({"action": "pause"}), &[]).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["paused"], true);
    let (_, out) = app
        .post(&path, json!({"action": "speed", "speed": 4}), &[])
        .await;
    assert_eq!(out["speed"], 4);
    let (_, out) = app.post(&path, json!({"action": "resume"}), &[]).await;
    assert_eq!(out["paused"], false);
    let ids = &app.seeded.ids;
    let token = storage::seed::issue_session(
        &app.pool,
        ids.tenant,
        ids.user,
        &["research:run", "dev:clock"],
        1,
    )
    .await
    .unwrap();
    let bearer = format!("Bearer {token}");
    let (status, out) = app
        .post(
            &path,
            json!({"action": "advance", "bars": 3}),
            &[("authorization", &bearer)],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["bar"], 3);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_flatten_preview_then_execute(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let account = app.seeded.ids.paper_account;
    let (status, plan) = app
        .request(
            Method::POST,
            &format!("/v1/accounts/{account}/flatten/preview"),
            None,
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(plan["lines"], json!([]));
    let (status, out) = app
        .post(
            &format!("/v1/accounts/{account}/flatten"),
            json!({"plan_digest": plan["plan_digest"], "reason": "test"}),
            &key("flatten-0001"),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{out}");
}

/// User decision D3 (2026-12-01, exits-only supervisor): with DESK_LIVE_TRADING off, a live
/// account with exposure may still be flattened (an exit), while approvals (entries) and GO LIVE
/// stay 403 LIVE_DISABLED. With no exposure the flatten is refused 403 as before.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_exits_only_allows_live_flatten_and_refuses_entries(pool: PgPool) {
    // TestApp::new runs with live_trading: false (testkit::test_config).
    let app = TestApp::new(pool).await;
    let account = app.seeded.ids.live_account;
    let flatten = |k: &'static str| {
        let app = &app;
        async move {
            let (status, plan) = app
                .request(
                    Method::POST,
                    &format!("/v1/accounts/{account}/flatten/preview"),
                    None,
                    &[],
                )
                .await;
            assert_eq!(status, StatusCode::OK, "{plan}");
            app.post(
                &format!("/v1/accounts/{account}/flatten"),
                json!({"plan_digest": plan["plan_digest"], "reason": "exits only"}),
                &key(k),
            )
            .await
        }
    };
    // Off: no live exposure, flag off: refused.
    let (status, out) = flatten("flatten-off-0001").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{out}");
    assert_eq!(out["code"], "LIVE_DISABLED");
    // Exits-only: an open live position.
    let run = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
            mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
            idempotency_key, request_hash, created_at)
         VALUES ($1,$2,'R-9003',$3,'live',$4,1,'full_team','earnings-session','test','Accepted',
            '[]','live-exits-only','h', now())",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .bind(run)
    .bind(account.as_uuid())
    .bind(app.seeded.ids.mandate.as_uuid())
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar, pace_mode)
         VALUES ($1,$2,'simulated', now(), 13, 'instant')",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .bind(run)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
           mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
           desired_protective_qty, confirmed_protective_qty, state, opened_at)
         VALUES ($1, gen_random_uuid(), $2, 'live', $3, $4, 'AAPL',
           'event-continuation@6', '{}', 5, 5, 0, 'open', now())",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .bind(account.as_uuid())
    .bind(app.seeded.ids.mandate.as_uuid())
    .bind(run)
    .execute(&app.pool)
    .await
    .unwrap();
    // a past order of the position at the live venue (a flatten inherits the venue; a live entry
    // row cannot be seeded without unlocked live access, so this is a finished exit)
    sqlx::query(
        "INSERT INTO desk.order_intent
           (tenant_id, account_id, environment, intent_id, client_order_id, kind, side,
            order_type, mandate_id, run_id, decision_digest, strategy_digest, instrument_id,
            quantity, fee_cap_usd, expires_at, state, leaves_qty, filled_qty, gateway)
         VALUES ($1, $2, 'live', gen_random_uuid(), 'exit-exits-only-0001', 'exit', 'sell',
            'market', $3, $4, 'sha256:d', 'sha256:s', 'AAPL', 5, 0, now() + interval '1 day',
            'filled', 0, 5, 'alpaca_live')",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .bind(account.as_uuid())
    .bind(app.seeded.ids.mandate.as_uuid())
    .bind(run)
    .execute(&app.pool)
    .await
    .unwrap();
    let (status, out) = flatten("flatten-exits-0001").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{out}");
    // the exit was queued: one flatten intent of the live account, to sell what is held
    let (queued, qty): (i64, Option<rust_decimal::Decimal>) = sqlx::query_as(
        "SELECT count(*), sum(quantity) FROM desk.order_intent
          WHERE account_id = $1 AND kind = 'flatten' AND side = 'sell'",
    )
    .bind(account.as_uuid())
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(queued, 1, "{out}");
    assert_eq!(qty, Some(rust_decimal::Decimal::from(5)));
    // Entries stay refused: a live approval is 403.
    let (path, mut body) = pending(&app).await;
    body["environment"] = json!("live");
    body["live_acknowledged"] = json!(true);
    let (status, out) = app
        .post(&format!("{path}/approve"), body, &key("approve-exits-0001"))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{out}");
    assert_eq!(out["code"], "LIVE_DISABLED");
    // GO LIVE stays refused.
    let (status, out) = app
        .post("/v1/live-access/unlock", json!({"confirm": "GO LIVE"}), &[])
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{out}");
    assert_eq!(out["code"], "LIVE_DISABLED");
}

/// A refused approve stores nothing under its (deterministic) Idempotency-Key: after the
/// refusal is cleared the same key and body succeed rather than replaying the refusal.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_a_refused_approve_leaves_its_key_reusable(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (path, body) = pending(&app).await;
    let ids = &app.seeded.ids;
    let set_paused = |p: bool| {
        sqlx::query("UPDATE desk.account SET paused = $3 WHERE tenant_id = $1 AND account_id = $2")
            .bind(ids.tenant.as_uuid())
            .bind(ids.paper_account.as_uuid())
            .bind(p)
            .execute(&app.pool)
    };
    set_paused(true).await.unwrap();
    let approve = format!("{path}/approve");
    let (status, refused) = app.post(&approve, body.clone(), &key("approve:crew")).await;
    assert_ne!(
        status,
        StatusCode::OK,
        "paused account must refuse: {refused}"
    );
    assert!(status.is_client_error(), "{status}: {refused}");
    set_paused(false).await.unwrap();
    let (status, out) = app.post(&approve, body, &key("approve:crew")).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["disposition"], "approved");
    assert_eq!(out["replayed"], false, "must not replay the refusal");
}
