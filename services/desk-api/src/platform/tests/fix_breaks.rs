//! Owner: REC (fix wave).
//! Break list and disposition (CA-11, SC-4) and the health report (CA-13).
use super::*;
use sqlx::PgPool;

const KEY: (&str, &str) = ("idempotency-key", "disposition-0001");

/// A critical break on the seeded paper account.
async fn open(app: &TestApp, kind: &str, details: Value) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.reconciliation_break
           (tenant_id, break_id, account_id, environment, kind, severity, details)
         VALUES ($1,$2,$3,'paper',$4,'critical',$5)",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .bind(id)
    .bind(app.seeded.ids.paper_account.as_uuid())
    .bind(kind)
    .bind(details)
    .execute(&app.pool)
    .await
    .unwrap();
    id
}

fn list_path(app: &TestApp) -> String {
    format!("/v1/accounts/{}/breaks", app.seeded.ids.paper_account)
}

fn dispose_path(app: &TestApp, id: Uuid) -> String {
    format!("{}/{id}/disposition", list_path(app))
}

fn body(disposition: &str) -> Value {
    json!({"disposition": disposition, "reason": "Venue statement matches the books."})
}

async fn scalar(app: &TestApp, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(&app.pool).await.unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn disposition_resolves_a_break_and_records_it(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = insert_run(&app, &app.seeded, &RunSpec::r1042(&app.seeded)).await;
    let external = open(&app, "external_activity", json!({"ref": "X1"})).await;
    let conflict = open(
        &app,
        "conflicting_execution",
        json!({"ref": format!("venue:{run}")}),
    )
    .await;
    let (status, listed) = app.get(&list_path(&app)).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["items"].as_array().unwrap().len(), 2);
    let before = activity_messages(&app).await.len();

    let path = dispose_path(&app, external);
    let (status, resolved) = app.post(&path, body("venue_confirmed"), &[KEY]).await;
    assert_eq!(status, StatusCode::OK, "{resolved}");
    assert_eq!(resolved["break_id"], external.to_string());
    assert_eq!(resolved["status"], "resolved");
    assert_eq!(
        resolved["disposition"],
        "venue_confirmed: Venue statement matches the books."
    );
    assert_eq!(resolved["resolved_by"], app.seeded.ids.user.to_string());
    assert!(resolved["resolved_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(activity_messages(&app).await.len(), before + 1);
    // A replay of the same request returns the stored answer and writes nothing.
    let (status, replay) = app.post(&path, body("venue_confirmed"), &[KEY]).await;
    assert_eq!((status, &replay), (StatusCode::OK, &resolved));
    assert_eq!(activity_messages(&app).await.len(), before + 1);
    let (status, error) = app.post(&path, body("written_off"), &[KEY]).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "IDEMPOTENCY_CONFLICT", "{error}");

    let (status, resolved) = app
        .post(
            &dispose_path(&app, conflict),
            body("booked_correction"),
            &[("idempotency-key", "disposition-0002")],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{resolved}");
    assert_eq!(activity_messages(&app).await.len(), before + 2);
    // Only the break that names a run has a trace to write to.
    assert_eq!(
        scalar(
            &app,
            "SELECT count(*) FROM desk.trace_event WHERE event_type = 'break.dispositioned'"
        )
        .await,
        1
    );
    // Nothing is re-enabled, and the account stays paused until the operator resumes it.
    const BLOCKED: &str = "SELECT count(*) FROM desk.account WHERE paused";
    assert_eq!(scalar(&app, BLOCKED).await, 1);
    let (status, resumed) = app
        .post(
            &format!("/v1/accounts/{}/resume", app.seeded.ids.paper_account),
            json!({"reason": "Books checked."}),
            &[("idempotency-key", "resume-0001")],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_eq!(resumed["paused"], false);
    assert_eq!(scalar(&app, BLOCKED).await, 0);

    let (_, open_now) = app.get(&list_path(&app)).await;
    assert_eq!(open_now["items"], json!([]));
    for filter in ["resolved", "all"] {
        let (_, listed) = app
            .get(&format!("{}?status={filter}", list_path(&app)))
            .await;
        assert_eq!(listed["items"].as_array().unwrap().len(), 2, "{filter}");
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn disposition_refusals(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let unknown = open(&app, "unknown_submission", json!({"ref": "i"})).await;
    let external = open(&app, "external_activity", json!({"ref": "X1"})).await;
    let (status, error) = app
        .post(&dispose_path(&app, unknown), body("acknowledged"), &[KEY])
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "CONFLICT");
    assert_eq!(
        error["message"],
        "Unknown submissions are resolved by a venue lookup."
    );

    let path = dispose_path(&app, external);
    for bad in [
        json!({"disposition": "acknowledged", "reason": "short"}),
        json!({"disposition": "acknowledged", "reason": "x".repeat(501)}),
        json!({"disposition": "ignored", "reason": "Venue statement matches."}),
    ] {
        let (status, error) = app.post(&path, bad, &[KEY]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{error}");
    }
    let (status, error) = app.post(&path, body("acknowledged"), &[]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{error}");

    let viewer = storage::seed::issue_session(
        &app.pool,
        app.seeded.ids.tenant,
        app.seeded.ids.user,
        &["research:read"],
        1,
    )
    .await
    .unwrap();
    let (status, _) = as_token(
        &app,
        &viewer,
        Method::POST,
        &path,
        Some(body("acknowledged")),
        &[KEY],
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let other = other_tenant(&app).await;
    for (method, path, request) in [
        (Method::GET, list_path(&app), None),
        (Method::POST, path.clone(), Some(body("acknowledged"))),
    ] {
        let (status, error) = as_token(&app, &other.token, method, &path, request, &[KEY]).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {error}");
    }
    let (status, _) = app
        .post(
            &dispose_path(&app, Uuid::new_v4()),
            body("acknowledged"),
            &[KEY],
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = app.post(&path, body("acknowledged"), &[KEY]).await;
    assert_eq!(status, StatusCode::OK);
    let (status, error) = app
        .post(
            &path,
            body("acknowledged"),
            &[("idempotency-key", "disposition-0003")],
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "CONFLICT");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_fresh_install_has_a_healthy_idle_worker(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (status, report) = app.get("/v1/admin/health-report").await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(
        report["account_worker"],
        json!({"last_heartbeat_at": null, "healthy": true})
    );
    assert_eq!(
        report["gateway"],
        json!({"kind": "simulator", "capabilities_ok": true, "writer_epoch": 1, "held": false})
    );
    assert_eq!(report["stream_lag_ms"], 0);
    assert_eq!(report["stream"], "none");

    // No lease: the row names where the paper account routes, not a default simulator.
    owner_sql(
        &app,
        "UPDATE desk.broker_connection SET support_status = 'withdrawn'
          WHERE tenant_id = $1 AND broker = 'simulator' AND environment = 'paper'",
    )
    .await;
    let (_, report) = app.get("/v1/admin/health-report").await;
    assert_eq!(report["gateway"]["kind"], "alpaca_paper", "{report}");
    assert_eq!(report["gateway"]["held"], false, "{report}");

    // Work that no writer holds is not healthy.
    insert_run(&app, &app.seeded, &RunSpec::r1042(&app.seeded)).await;
    let (_, report) = app.get("/v1/admin/health-report").await;
    assert_eq!(report["account_worker"]["healthy"], false, "{report}");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_report_shows_the_lease_holding_gateway_and_its_stream(pool: PgPool) {
    let app = TestApp::new(pool).await;
    sqlx::query(
        "INSERT INTO desk.account_writer_lease (tenant_id, account_id, environment, writer_epoch,
           owner_id, lease_expires_at, gateway)
         VALUES ($1,$2,'paper',7,'w',now() + interval '30 seconds','alpaca_paper')",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .bind(app.seeded.ids.paper_account.as_uuid())
    .execute(&app.pool)
    .await
    .unwrap();
    owner_sql(
        &app,
        "INSERT INTO desk.broker_cursor (tenant_id, connection_id, stream, cursor_value, updated_at)
         SELECT tenant_id, connection_id, 'reconcile', 'c', now() - interval '90 seconds'
           FROM desk.broker_connection WHERE tenant_id = $1 AND broker = 'alpaca'",
    )
    .await;
    let (_, report) = app.get("/v1/admin/health-report").await;
    assert_eq!(
        report["gateway"],
        json!({"kind": "alpaca_paper", "capabilities_ok": true, "writer_epoch": 7, "held": true})
    );
    assert_eq!(report["egress"]["paper_broker"], "alpaca_paper");
    assert_eq!(report["account_worker"]["healthy"], true);
    let lag = report["stream_lag_ms"].as_i64().unwrap();
    assert!((90_000..150_000).contains(&lag), "{lag}");
    assert_eq!(report["stream"], "broker");

    open(&app, "schema_drift", json!({"ref": "alpaca"})).await;
    owner_sql(
        &app,
        "UPDATE desk.account_writer_lease SET lease_expires_at = now() - interval '1 minute'
          WHERE tenant_id = $1",
    )
    .await;
    let (_, report) = app.get("/v1/admin/health-report").await;
    assert_eq!(report["gateway"]["capabilities_ok"], false);
    assert_eq!(report["account_worker"]["healthy"], false);
}
