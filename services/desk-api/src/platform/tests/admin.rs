use super::*;
use sqlx::PgPool;

/// The newest embedded migration: v2 slices add migrations in parallel (0009+).
fn latest_migration() -> i64 {
    storage::MIGRATOR.iter().map(|m| m.version).max().unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn health_is_public_and_ready(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let res = app.send(Method::GET, "/v1/health", None, &[]).await;
    assert_eq!(
        TestApp::read(res).await,
        (
            StatusCode::OK,
            json!({"status": "ok", "ready": true, "schema_version": latest_migration()})
        )
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn health_report_tracks_heartbeats(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let path = "/v1/admin/health-report";
    let (status, body) = app.get(path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["schema_version"], latest_migration());
    assert_eq!(body["migrations_applied"], true);
    assert_eq!(body["mode"], "paper");
    assert_eq!(body["feed"], json!({"kind": "fixture", "healthy": true}));
    // earnings-session, earnings-session-t2 (Ennead_8 Target 2) and wide-spread-session.
    assert_eq!(body["fixtures"].as_array().unwrap().len(), 3);
    assert_eq!(body["fixtures"][0]["fixture"], "earnings-session");
    assert_eq!(body["fixtures"][0]["ok"], true);
    assert_eq!(body["gateway"]["writer_epoch"], 1);
    assert_eq!(body["model_routes"].as_array().unwrap().len(), 6);
    assert_eq!(
        body["egress"],
        json!({"live": "disabled", "paper_broker": "simulator"})
    );
    assert!(body["time_skew_ms"].as_i64().unwrap() < 60_000);
    assert_eq!(
        body["research_worker"],
        json!({"last_heartbeat_at": null, "healthy": false})
    );
    // CA-13: a fresh install with no work and no lease yet is not unhealthy.
    assert_eq!(
        body["account_worker"],
        json!({"last_heartbeat_at": null, "healthy": true})
    );

    let beat = json!({"worker_id": "research-1", "provider": "fixture"});
    let res = app
        .send(
            Method::POST,
            "/internal/v1/heartbeat",
            Some(beat.clone()),
            &[],
        )
        .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let (status, _) = app.internal_post("/internal/v1/heartbeat", beat).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    sqlx::query(
        "INSERT INTO desk.account_writer_lease (tenant_id, account_id, environment, writer_epoch, owner_id,
           lease_expires_at) VALUES ($1,$2,'paper',1,'w',now() + interval '30 seconds')",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .bind(app.seeded.ids.paper_account.as_uuid())
    .execute(&app.pool)
    .await
    .unwrap();
    let (_, body) = app.get(path).await;
    for worker in ["research_worker", "account_worker"] {
        assert_eq!(body[worker]["healthy"], true, "{body}");
        assert!(body[worker]["last_heartbeat_at"].is_string());
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admin_routes_need_scope_and_tenant(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let viewer = storage::seed::issue_session(
        &app.pool,
        app.seeded.ids.tenant,
        app.seeded.ids.user,
        &["research:read"],
        1,
    )
    .await
    .unwrap();
    let other = other_tenant(&app).await;
    let account = app.seeded.ids.paper_account;
    let egress = json!({"enable": false, "disposition": "test"});
    for (method, path, body) in [
        (Method::GET, "/v1/admin/health-report".to_string(), None),
        (
            Method::POST,
            format!("/v1/admin/accounts/{account}/reconcile"),
            None,
        ),
        (
            Method::POST,
            format!("/v1/admin/accounts/{account}/egress"),
            Some(egress),
        ),
    ] {
        let (status, _) = as_token(&app, &viewer, method.clone(), &path, body.clone(), &[]).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        if method == Method::POST {
            let (status, body) = as_token(&app, &other.token, method, &path, body, &[]).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        }
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn reconcile_and_egress_delegate_to_the_account_worker(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let account = app.seeded.ids.paper_account;
    let (status, report) = app
        .request(
            Method::POST,
            &format!("/v1/admin/accounts/{account}/reconcile"),
            None,
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["account_id"], account.to_string());
    let (status, report) = app
        .post(
            &format!("/v1/admin/accounts/{account}/egress"),
            json!({"enable": false, "disposition": "maintenance"}),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["egress_enabled"], false);
}
