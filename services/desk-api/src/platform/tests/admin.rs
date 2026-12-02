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

/// R-G 4 / R-H 2: the report states the operator flag and the live egress it really has. Flag
/// off: `live_trading` false, mode paper. Flag on but live access not ready: the flag shows, live
/// egress stays disabled (egress.live is `enabled` only when the flag is on and live access is
/// ready).
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn health_report_states_the_operator_flag_and_live_egress(pool: PgPool) {
    let app = TestApp::new(pool.clone()).await;
    let (_, body) = app.get("/v1/admin/health-report").await;
    assert_eq!(body["live_trading"], false, "{body}");
    assert_eq!(body["mode"], "paper");
    assert_eq!(body["egress"]["live"], "disabled");
    let flagged = TestApp::with_state(pool, |state| {
        state.cfg = std::sync::Arc::new(crate::ApiConfig {
            live_trading: true,
            ..crate::testkit::test_config("test-service-token")
        });
    })
    .await;
    let (status, body) = flagged.get("/v1/admin/health-report").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["live_trading"], true, "{body}");
    // `mode` is the configured DESK_MODE, not the operator flag
    assert_eq!(body["mode"], "paper");
    assert_eq!(body["egress"]["live"], "disabled");
    assert_eq!(body["live"]["mode"], "full", "{body}");
    assert_eq!(body["live"]["operator_enabled"], true);
    assert_eq!(body["live"]["live_ready"], false);
    // No worker ever held the live lease: stated as not healthy, with no expiry; no venue break;
    // no exposure; and the build is the compiled one (this test crate is a testkit build).
    assert_eq!(body["live"]["worker_healthy"], false, "{body}");
    assert_eq!(
        body["live"]["worker_lease_expires_at"],
        serde_json::Value::Null,
        "{body}"
    );
    assert_eq!(
        body["live"]["venue_break"],
        serde_json::Value::Null,
        "{body}"
    );
    assert_eq!(body["live"]["live_exposure"], false, "{body}");
    assert_eq!(body["live"]["build"], "testkit", "{body}");
}

/// The live block states the live account's writer lease (full and stale), the newest open
/// critical venue break, and exposure; each read on its own rows, never guessed.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn health_report_live_block_states_worker_break_and_exposure(pool: PgPool) {
    let flagged = |pool: PgPool, on: bool| {
        TestApp::with_state(pool, move |state| {
            state.cfg = std::sync::Arc::new(crate::ApiConfig {
                live_trading: on,
                ..crate::testkit::test_config("test-service-token")
            });
        })
    };
    let app = flagged(pool.clone(), true).await;
    let (tenant, live) = (app.seeded.ids.tenant, app.seeded.ids.live_account);
    let lease = |expires: &'static str| {
        let pool = app.pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO desk.account_writer_lease
                   (tenant_id, account_id, environment, writer_epoch, owner_id, lease_expires_at)
                 VALUES ($1, $2, 'live', 1, 'w1', now() + $3::interval)
                 ON CONFLICT (tenant_id, account_id, environment)
                 DO UPDATE SET lease_expires_at = EXCLUDED.lease_expires_at",
            )
            .bind(tenant.as_uuid())
            .bind(live.as_uuid())
            .bind(expires)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    // Full: lease held and unexpired.
    lease("1 minute").await;
    let (_, body) = app.get("/v1/admin/health-report").await;
    assert_eq!(body["live"]["mode"], "full", "{body}");
    assert_eq!(body["live"]["worker_healthy"], true, "{body}");
    assert!(
        body["live"]["worker_lease_expires_at"].is_string(),
        "{body}"
    );
    assert_eq!(
        body["live"]["venue_break"],
        serde_json::Value::Null,
        "{body}"
    );
    // Stale worker: the lease ran out.
    lease("-1 minute").await;
    let (_, body) = app.get("/v1/admin/health-report").await;
    assert_eq!(body["live"]["worker_healthy"], false, "{body}");
    // An open critical venue break is named; a warning or an unrelated break is not.
    for (kind, severity, details) in [
        ("uncovered_quantity", "critical", json!({"ref": "e1"})),
        ("foreign_holding", "warning", json!({"ref": "XYZ"})),
        (
            "venue_unreadable",
            "critical",
            json!({"ref": "venue", "problem": "the live venue could not be read"}),
        ),
    ] {
        sqlx::query(
            "INSERT INTO desk.reconciliation_break
               (tenant_id, break_id, account_id, environment, kind, severity, details)
             VALUES ($1, gen_random_uuid(), $2, 'live', $3, $4, $5)",
        )
        .bind(tenant.as_uuid())
        .bind(live.as_uuid())
        .bind(kind)
        .bind(severity)
        .bind(details)
        .execute(&app.pool)
        .await
        .unwrap();
    }
    let (_, body) = app.get("/v1/admin/health-report").await;
    let venue_break = &body["live"]["venue_break"];
    assert_eq!(venue_break["kind"], "venue_unreadable", "{body}");
    assert_eq!(venue_break["detail"], "the live venue could not be read");
    assert!(venue_break["opened_at"].is_string());
    // Exits-only: flag off, live exposure.
    sqlx::query(
        "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
           mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
           desired_protective_qty, confirmed_protective_qty, state, opened_at)
         VALUES ($1, gen_random_uuid(), $2, 'live', $3, gen_random_uuid(), 'AAPL',
           'event-continuation@6', '{}', 5, 5, 0, 'open', now())",
    )
    .bind(tenant.as_uuid())
    .bind(live.as_uuid())
    .bind(app.seeded.ids.mandate.as_uuid())
    .execute(&app.pool)
    .await
    .unwrap();
    let off = flagged(pool, false).await;
    let (_, body) = off.get("/v1/admin/health-report").await;
    assert_eq!(body["live"]["mode"], "exits_only", "{body}");
    assert_eq!(body["live"]["live_exposure"], true, "{body}");
    assert_eq!(body["live"]["operator_enabled"], false);
    assert_eq!(body["live"]["venue_break"]["kind"], "venue_unreadable");
}

/// The `live` block of the health report: flag off without exposure is `off`, flag off with live
/// exposure is `exits_only`, flag on is `full`.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn health_report_live_block_follows_the_live_mode(pool: PgPool) {
    let app = TestApp::new(pool.clone()).await;
    let (status, body) = app.get("/v1/admin/health-report").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["live"]["mode"], "off", "{body}");
    assert_eq!(body["live"]["operator_enabled"], false);
    assert_eq!(body["live"]["live_ready"], false);
    sqlx::query(
        "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
           mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
           desired_protective_qty, confirmed_protective_qty, state, opened_at)
         VALUES ($1, gen_random_uuid(), $2, 'live', $3, gen_random_uuid(), 'AAPL',
           'event-continuation@6', '{}', 5, 5, 0, 'open', now())",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .bind(app.seeded.ids.live_account.as_uuid())
    .bind(app.seeded.ids.mandate.as_uuid())
    .execute(&app.pool)
    .await
    .unwrap();
    let (_, body) = app.get("/v1/admin/health-report").await;
    assert_eq!(body["live"]["mode"], "exits_only", "{body}");
    assert_eq!(body["mode"], "paper");
    let flagged = TestApp::with_state(pool, |state| {
        state.cfg = std::sync::Arc::new(crate::ApiConfig {
            live_trading: true,
            ..crate::testkit::test_config("test-service-token")
        });
    })
    .await;
    let (_, body) = flagged.get("/v1/admin/health-report").await;
    assert_eq!(body["live"]["mode"], "full", "{body}");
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

/// R-G 4: `feed.kind` is the API's own view from stored data. `market` only while the worker's
/// newest successful quotes, trades or bars poll is recent; a stale success, a failed poll or a
/// news/calendar-only success stays `fixture`.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn health_report_feed_is_market_only_after_a_recent_successful_poll(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let path = "/v1/admin/health-report";
    let poll = |kind: &'static str, success: Option<&'static str>, error: Option<&'static str>| {
        let pool = app.pool.clone();
        let tenant = app.seeded.ids.tenant;
        let connection = app.seeded.ids.connections[1];
        async move {
            sqlx::query(&format!(
                "INSERT INTO desk.market_feed_status (tenant_id, connection_id, feed_kind,
                   last_attempt_at, last_success_at, last_error, consecutive_failures)
                 VALUES ($1, $2, $3, now(), {}, $4, 0)
                 ON CONFLICT (tenant_id, connection_id, feed_kind) DO UPDATE SET
                   last_attempt_at = EXCLUDED.last_attempt_at,
                   last_success_at = EXCLUDED.last_success_at, last_error = EXCLUDED.last_error",
                success.map_or("NULL".to_string(), |ago| format!(
                    "now() - interval '{ago}'"
                ))
            ))
            .bind(tenant.as_uuid())
            .bind(connection.as_uuid())
            .bind(kind)
            .bind(error)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    let fixture = json!({"kind": "fixture", "healthy": true});

    // A poll that never succeeded, and feeds that carry no prices, are not a market feed.
    poll("quotes", None, Some("503 from the data API")).await;
    poll("news", Some("5 seconds"), None).await;
    poll("calendar", Some("5 seconds"), None).await;
    let (_, body) = app.get(path).await;
    assert_eq!(body["feed"], fixture, "{body}");

    // A success that is no longer recent is not a market feed either.
    poll("bars", Some("20 minutes"), None).await;
    let (_, body) = app.get(path).await;
    assert_eq!(body["feed"], fixture, "{body}");

    poll("quotes", Some("30 seconds"), None).await;
    let (_, body) = app.get(path).await;
    assert_eq!(body["feed"]["kind"], "market", "{body}");
    assert_eq!(body["feed"]["name"], "iex", "{body}");
    assert_eq!(body["feed"]["healthy"], true);
    assert!(body["feed"]["last_success_at"].is_string(), "{body}");
    // A recent success whose newest attempt failed: still a market feed, but not healthy.
    poll("quotes", Some("30 seconds"), Some("timeout")).await;
    let (_, body) = app.get(path).await;
    assert_eq!(body["feed"]["kind"], "market", "{body}");
    assert_eq!(body["feed"]["healthy"], false, "{body}");
    // The configured mode is unchanged by what is ingested.
    assert_eq!(body["mode"], "paper");
}
