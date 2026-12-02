use super::*;
use crate::sse::SseHub;
use axum::body::Body;
use http_body_util::BodyExt;
use sqlx::PgPool;
use std::time::Duration;

/// An open SSE response, parsed into (event, id, data) messages.
struct Stream {
    body: Body,
    buffer: String,
}

impl Stream {
    async fn open(app: &TestApp, path: &str, headers: &[(&str, &str)]) -> Self {
        let auth = format!("Bearer {}", app.seeded.token);
        let mut all = headers.to_vec();
        all.push(("authorization", &auth));
        let res = app.send(Method::GET, path, None, &all).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(res.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream"));
        Self {
            body: res.into_body(),
            buffer: String::new(),
        }
    }

    async fn next(&mut self) -> (String, Option<i64>, Value) {
        loop {
            if let Some(end) = self.buffer.find("\n\n") {
                let block: String = self.buffer.drain(..end + 2).collect();
                let field = |name: &str| {
                    block
                        .lines()
                        .find_map(|l| l.strip_prefix(name))
                        .map(|v| v.trim().to_string())
                };
                let Some(event) = field("event:") else {
                    continue;
                };
                let data = serde_json::from_str(&field("data:").unwrap()).unwrap();
                return (event, field("id:").map(|v| v.parse().unwrap()), data);
            }
            let frame = tokio::time::timeout(Duration::from_secs(10), self.body.frame())
                .await
                .expect("stream stalled")
                .expect("stream ended")
                .unwrap();
            if let Ok(data) = frame.into_data() {
                self.buffer.push_str(std::str::from_utf8(&data).unwrap());
            }
        }
    }

    /// Reads messages until one of kind `event`; returns the trace seqs seen on the way.
    async fn until(&mut self, event: &str) -> (Vec<i64>, Value) {
        let mut seqs = Vec::new();
        loop {
            let (kind, id, data) = self.next().await;
            if kind == "trace" {
                assert_eq!(data["seq"].as_i64(), id);
                seqs.push(id.unwrap());
            }
            if kind == event {
                return (seqs, data);
            }
        }
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn backlog_live_delivery_and_clock_gating(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = seed_r1042(&app).await;
    append(
        &app,
        run,
        "later",
        EventType::FillBooked,
        "account.gateway",
        Some(tape(12, -1)),
    )
    .await;
    let mut stream = Stream::open(&app, &format!("/v1/runs/{run}/events"), &[]).await;
    let (backlog, clock) = stream.until("clock").await;
    // Bar 12 is still hidden at bar 10.
    assert_eq!(backlog, [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(clock["bar"], 10);
    assert_eq!(stream.until("run").await.1["status"], "Review ready");

    owner_sql(
        &app,
        "UPDATE desk.run_clock SET bar = 12 WHERE tenant_id = $1",
    )
    .await;
    let (seen, clock) = stream.until("clock").await;
    assert_eq!((seen, clock["bar"].clone()), (vec![9], json!(12)));

    append(&app, run, "live", EventType::UsageRecorded, "api", None).await;
    let (seen, _) = stream.until("trace").await;
    assert_eq!(seen, [10]);

    owner_sql(
        &app,
        "UPDATE desk.workflow_run SET status = 'Accepted' WHERE tenant_id = $1",
    )
    .await;
    let (seen, run_dto) = stream.until("run").await;
    assert_eq!(
        (seen, run_dto["status"].clone()),
        (vec![], json!("Accepted"))
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn resumes_from_last_event_id_or_after_without_duplicates(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = seed_r1042(&app).await;
    let path = format!("/v1/runs/{run}/events?after=2");
    let mut stream = Stream::open(&app, &path, &[]).await;
    assert_eq!(stream.until("clock").await.0, [3, 4, 5, 6, 7, 8]);
    // The header wins over the query the browser repeats on reconnect.
    let mut stream = Stream::open(&app, &path, &[("last-event-id", "6")]).await;
    assert_eq!(stream.until("clock").await.0, [7, 8]);
    append(&app, run, "live", EventType::UsageRecorded, "api", None).await;
    assert_eq!(stream.until("trace").await.0, [9]);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn json_page(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = seed_r1042(&app).await;
    let (status, body) = app
        .get(&format!("/v1/runs/{run}/events?format=json&after=5"))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["last_seq"], 8);
    assert_eq!(body["items"].as_array().unwrap().len(), 3);
    let (_, body) = app
        .get(&format!("/v1/runs/{run}/events?format=json&after=8"))
        .await;
    assert_eq!(body, json!({"items": [], "last_seq": 8}));
}

/// Spec test 6: a stream for another environment's account is not found in this paper API.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_live_run_stream_is_not_found(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let mandate = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment, current_revision)
         VALUES ($1,$2,$3,'live',1)",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .bind(mandate)
    .bind(app.seeded.ids.live_account.as_uuid())
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.mandate_version (tenant_id, mandate_id, revision, status, name, capital_usd,
           planned_loss_usd, stress_limit_usd, daily_loss_usd, daily_model_budget_usd, authority,
           strategy_version_ids, policy, policy_digest)
         SELECT tenant_id, $2, 1, 'draft', 'Live', capital_usd, planned_loss_usd, stress_limit_usd,
           daily_loss_usd, daily_model_budget_usd, authority, strategy_version_ids, policy, policy_digest
           FROM desk.mandate_version WHERE tenant_id = $1 AND mandate_id = $3",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .bind(mandate)
    .bind(app.seeded.ids.mandate.as_uuid())
    .execute(&app.pool)
    .await
    .unwrap();
    let spec = RunSpec {
        run: Uuid::new_v4(),
        display_id: "R-2000",
        account: app.seeded.ids.live_account,
        environment: Environment::Live,
        mandate,
    };
    let run = insert_run(&app, &app.seeded, &spec).await;
    for path in [
        format!("/v1/runs/{run}/events"),
        format!("/v1/runs/{run}/snapshot"),
        format!("/v1/runs/{}/events", Uuid::new_v4()),
    ] {
        assert_eq!(app.get(&path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn hub_broadcasts_notifications_and_shutdown_ends_streams(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = insert_run(&app, &app.seeded, &RunSpec::r1042(&app.seeded)).await;
    let hub = SseHub::new(app.api_pool.clone());
    let mut seqs = hub.subscribe(run);
    // LISTEN starts with the first subscriber, so retry until one notification arrives.
    let mut got = None;
    for i in 0..50 {
        let seq = append(
            &app,
            run,
            &format!("k{i}"),
            EventType::UsageRecorded,
            "api",
            None,
        )
        .await;
        if let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(200), seqs.recv()).await {
            assert!(n <= seq);
            got = Some(n);
            break;
        }
    }
    assert!(got.is_some(), "no notification");

    let state = crate::AppState::new(
        app.api_pool.clone(),
        crate::testkit::test_config(&app.service_token),
    );
    let hub = state.sse.clone();
    let mut app = app;
    app.router = crate::router(state);
    let mut stream = Stream::open(&app, &format!("/v1/runs/{run}/events"), &[]).await;
    stream.until("run").await;
    hub.shutdown();
    let end = tokio::time::timeout(Duration::from_secs(5), async {
        while stream.body.frame().await.is_some() {}
    })
    .await;
    assert!(end.is_ok(), "stream stayed open after shutdown");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_revoked_session_ends_the_stream(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = insert_run(&app, &app.seeded, &RunSpec::r1042(&app.seeded)).await;
    let mut stream = Stream::open(&app, &format!("/v1/runs/{run}/events"), &[]).await;
    stream.until("run").await;
    owner_sql(
        &app,
        "UPDATE desk.session SET revoked_at = now() WHERE tenant_id = $1",
    )
    .await;
    let end = tokio::time::timeout(Duration::from_secs(5), async {
        while stream.body.frame().await.is_some() {}
    })
    .await;
    assert!(end.is_ok(), "stream stayed open after revocation");
}

/// R-G 10: a terminal run's stream ends once everything is delivered, and says so.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_terminal_run_ends_its_stream(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = insert_run(&app, &app.seeded, &RunSpec::r1042(&app.seeded)).await;
    owner_sql(
        &app,
        "UPDATE desk.workflow_run SET status = 'Closed' WHERE tenant_id = $1",
    )
    .await;
    let mut stream = Stream::open(&app, &format!("/v1/runs/{run}/events"), &[]).await;
    stream.until("end").await;
    let end = tokio::time::timeout(Duration::from_secs(5), async {
        while stream.body.frame().await.is_some() {}
    })
    .await;
    assert!(end.is_ok(), "stream stayed open on a terminal run");
}

/// What follows a close (the review, the settled usage, the final receipt) still reaches an open
/// page: the stream ends only after the terminal run has been silent, not at the first terminal
/// status. Found by the real-backend suite: receipts stayed "Provisional" until a reload.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_event_after_the_close_is_delivered_before_the_stream_ends(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = seed_r1042(&app).await;
    owner_sql(
        &app,
        "UPDATE desk.workflow_run SET status = 'Closed' WHERE tenant_id = $1",
    )
    .await;
    let mut stream = Stream::open(&app, &format!("/v1/runs/{run}/events"), &[]).await;
    assert_eq!(stream.until("run").await.1["status"], "Closed");
    append(
        &app,
        run,
        "after-close",
        EventType::UsageRecorded,
        "api",
        None,
    )
    .await;
    let mut seen = Vec::new();
    loop {
        let (event, id, _) = stream.next().await;
        match event.as_str() {
            "trace" => seen.extend(id),
            "end" => break,
            _ => {}
        }
    }
    assert_eq!(
        seen.len(),
        1,
        "the event appended after the close was not streamed: {seen:?}"
    );
}

/// R-G 10: one session may hold at most MAX_STREAMS_PER_SESSION streams; the next is a 429, and
/// closing one frees a slot.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_session_has_a_stream_cap(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = insert_run(&app, &app.seeded, &RunSpec::r1042(&app.seeded)).await;
    let path = format!("/v1/runs/{run}/events");
    let mut open = Vec::new();
    for _ in 0..crate::routes::sse::MAX_STREAMS_PER_SESSION {
        open.push(Stream::open(&app, &path, &[]).await);
    }
    let auth = format!("Bearer {}", app.seeded.token);
    let res = app
        .send(
            Method::GET,
            &path,
            None,
            &[("authorization", auth.as_str())],
        )
        .await;
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    drop(open.pop());
    let res = app
        .send(
            Method::GET,
            &path,
            None,
            &[("authorization", auth.as_str())],
        )
        .await;
    assert_eq!(res.status(), StatusCode::OK);
}
