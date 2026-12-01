//! A whole desk on a throwaway `desk_it_<uuid>` database: the API in this process as `desk_api`,
//! the account worker as a child process (this test binary re-executed) as `desk_worker`, and the
//! real research worker (`--provider fixture`) as `desk_research`. The owner connection is used
//! only to provision, to inspect and to induce operator-side faults.
#![allow(dead_code)]

use domain::enums::{FixtureId, PaceMode, RunVariant};
use domain::time::SystemClock;
use reqwest::Method;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use storage::research::StartRunInput;
use storage::seed::{SeedIds, OWNER_SCOPES};
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

pub const WORKER_ENV: &str = "DESK_IT_WORKER";

pub fn repo(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name)
}

pub fn read_json(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(repo(path)).expect(path)).expect(path)
}

/// The body of the account worker child process; does nothing in a normal test run.
pub fn worker_process() {
    if std::env::var_os(WORKER_ENV).is_none() {
        return;
    }
    let _ = tracing_subscriber::fmt()
        .with_env_filter("info,sqlx=warn")
        .with_writer(std::io::stdout)
        .try_init();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let cfg = account_worker::WorkerConfig::from_env().expect("worker config");
            account_worker::run(cfg, CancellationToken::new())
                .await
                .expect("account worker");
        });
}

pub struct Desk {
    pub owner: PgPool,
    pub database: String,
    pub ids: SeedIds,
    pub base: String,
    /// The API as the research worker sees it: a recording pass-through.
    research_url: String,
    pub token: String,
    pub http: reqwest::Client,
    pub dir: tempfile::TempDir,
    api: CancellationToken,
    worker: Option<Child>,
    research: Option<Child>,
}

impl Drop for Desk {
    fn drop(&mut self) {
        self.api.cancel();
        for child in [self.worker.as_mut(), self.research.as_mut()]
            .into_iter()
            .flatten()
        {
            let _ = child.start_kill();
        }
        if std::thread::panicking() {
            for log in ["worker.log", "research.log"] {
                let text = std::fs::read_to_string(self.dir.path().join(log)).unwrap_or_default();
                let lines: Vec<&str> = text.lines().collect();
                let tail = lines.len().saturating_sub(25);
                eprintln!("--- {log} ---\n{}", lines[tail..].join("\n"));
            }
        }
        let _ = std::process::Command::new("dropdb")
            .args(["--force", "--if-exists", "-h", "localhost", &self.database])
            .status();
    }
}

fn role_url(role: &str, database: &str) -> String {
    format!("postgres://{role}:dev@localhost:5432/{database}")
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("port")
        .local_addr()
        .expect("address")
        .port()
}

impl Desk {
    /// Migrated, reference data loaded, workspace seeded, API listening. No workers, no runs.
    pub async fn start() -> Self {
        let database = format!("desk_it_{}", uuid::Uuid::new_v4().simple());
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect("postgres://localhost:5432/postgres")
            .await
            .expect("admin connection");
        sqlx::query(&format!("CREATE DATABASE {database}"))
            .execute(&admin)
            .await
            .expect("create database");
        admin.close().await;
        let owner = PgPoolOptions::new()
            .max_connections(4)
            .connect(&format!("postgres://localhost:5432/{database}"))
            .await
            .expect("owner connection");
        storage::MIGRATOR.run(&owner).await.expect("migrations");
        storage::reference::load(&owner, &repo("fixtures"), &repo("strategies"))
            .await
            .expect("reference data");
        let ids = storage::seed::seed_workspace(&owner, &repo("fixtures"))
            .await
            .expect("seed");
        let token = storage::seed::issue_session(&owner, ids.tenant, ids.user, &OWNER_SCOPES, 1)
            .await
            .expect("session");
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(dir.path().join("service_token"), "acceptance-service-token")
            .expect("token");
        let api = CancellationToken::new();
        let base = start_api(&database, domain::enums::Environment::Paper, api.clone()).await;
        let research_url = start_recorder(base.clone(), api.clone()).await;
        Self {
            research_url,
            owner,
            database,
            ids,
            base,
            token,
            http: reqwest::Client::new(),
            dir,
            api,
            worker: None,
            research: None,
        }
    }

    /// As `deskctl migrate --seed`: the seeded run R-1042, started by the owner.
    pub async fn seed_run(&self) -> String {
        let run = storage::research::start_run(
            &self.owner,
            self.ids.tenant,
            &repo("fixtures"),
            &repo("strategies"),
            StartRunInput {
                mandate_id: self.ids.mandate,
                fixture: FixtureId::EarningsSession,
                variant: RunVariant::FullTeam,
                pace_mode: PaceMode::Seed,
                trigger: "seed".into(),
                seed: 42,
                idempotency_key: "seed-run-r-1042".into(),
                request_hash: "seed-run-r-1042".into(),
                evaluation: None,
            },
            &SystemClock,
        )
        .await
        .expect("seeded run");
        run.run_id.to_string()
    }

    fn log(&self, name: &str) -> (Stdio, Stdio) {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.path().join(name))
            .expect("log");
        (file.try_clone().expect("log").into(), file.into())
    }

    pub fn start_worker(&mut self, extra: &[(&str, &str)]) {
        let (out, err) = self.log("worker.log");
        let mut command = Command::new(std::env::current_exe().expect("test binary"));
        command
            .args(["worker_process", "--exact", "--nocapture"])
            .env(WORKER_ENV, "1")
            .env("DESK_DATABASE_URL", role_url("desk_worker", &self.database))
            .env("DESK_SIM_STATE_DIR", self.dir.path().join("sim"))
            .env("DESK_FIXTURES_DIR", repo("fixtures"))
            .env("DESK_STRATEGIES_DIR", repo("strategies"))
            .env("DESK_GATEWAY", "simulator")
            .env("DESK_RECONCILE_SECS", "1")
            .env_remove("DESK_SIM_FAULTS")
            .stdout(out)
            .stderr(err)
            .kill_on_drop(true);
        for (k, v) in extra {
            command.env(k, v);
        }
        self.worker = Some(command.spawn().expect("account worker"));
    }

    /// SIGKILL: nothing is flushed or marked.
    pub async fn kill_worker(&mut self) {
        let mut child = self.worker.take().expect("a running worker");
        assert!(
            child.try_wait().expect("status").is_none(),
            "the worker had already exited"
        );
        child.kill().await.expect("kill");
    }

    pub fn start_research(&mut self, extra: &[(&str, &str)]) {
        let (out, err) = self.log("research.log");
        let api_url = &self.research_url;
        let worker = repo("services/research-worker");
        let mut command = Command::new(worker.join(".venv/bin/research-worker"));
        command
            .args(["--provider", "fixture"])
            .current_dir(&worker)
            .env("DESK_API_URL", api_url)
            .env(
                "DESK_SERVICE_TOKEN_FILE",
                self.dir.path().join("service_token"),
            )
            .env(
                "DESK_RESEARCH_DSN",
                format!(
                    "host=localhost port=5432 dbname={} user=desk_research password=dev",
                    self.database
                ),
            )
            .env("DESK_FIXTURES_DIR", repo("fixtures"))
            .env_remove("DESK_FIXTURE_FAULTS")
            .stdout(out)
            .stderr(err)
            .kill_on_drop(true);
        for (k, v) in extra {
            command.env(k, v);
        }
        self.research =
            Some(command.spawn().expect(
                "research worker: run `uv sync --frozen` in services/research-worker first",
            ));
    }

    pub async fn stop_research(&mut self) {
        if let Some(mut child) = self.research.take() {
            child.kill().await.expect("kill research");
        }
    }

    /// Both workers.
    pub fn start_workers(&mut self) {
        self.start_worker(&[]);
        self.start_research(&[]);
    }

    pub async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> (u16, Value) {
        let mut request = self
            .http
            .request(method.clone(), format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(20));
        for (k, v) in headers {
            request = request.header(*k, *v);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.expect("request");
        let status = response.status().as_u16();
        let text = response.text().await.expect("body");
        let value = serde_json::from_str(&text).unwrap_or(Value::String(text));
        record(method.as_str(), path, status, &value);
        (status, value)
    }

    pub async fn get(&self, path: &str) -> Value {
        let (status, body) = self.send(Method::GET, path, None, &[]).await;
        assert_eq!(status, 200, "GET {path}: {body}");
        body
    }

    pub async fn post(&self, path: &str, body: Option<Value>) -> (u16, Value) {
        let key = uuid::Uuid::new_v4().to_string();
        self.send(Method::POST, path, body, &[("Idempotency-Key", &key)])
            .await
    }

    pub async fn start_run(&self, mandate: &str, body: Value) -> Value {
        let (status, run) = self
            .post(&format!("/v1/mandates/{mandate}/runs"), Some(body))
            .await;
        assert_eq!(status, 202, "{run}");
        run
    }

    pub fn account(&self) -> String {
        self.ids.paper_account.to_string()
    }

    pub fn mandate(&self) -> String {
        self.ids.mandate.to_string()
    }

    pub async fn run_of(&self, run: &str) -> Value {
        self.get(&format!("/v1/runs/{run}")).await
    }

    pub async fn wait_status(&self, run: &str, wanted: &str, secs: u64) -> Value {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let body = self.run_of(run).await;
            if body["status"] == wanted {
                return body;
            }
            assert!(
                Instant::now() < deadline,
                "run {run} did not reach {wanted} in {secs} s: {body}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .expect(sql)
    }

    pub async fn text(&self, sql: &str) -> String {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .expect(sql)
    }

    pub async fn execute(&self, sql: &str) {
        sqlx::raw_sql(sql).execute(&self.owner).await.expect(sql);
    }

    pub async fn wait_count(&self, sql: &str, wanted: i64, secs: u64) {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let found = self.count(sql).await;
            if found == wanted {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{sql}: wanted {wanted}, still {found}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub async fn open_breaks(&self) -> Vec<(String, String)> {
        sqlx::query_as(
            "SELECT kind, severity FROM desk.reconciliation_break WHERE status = 'open'
              ORDER BY kind, severity",
        )
        .fetch_all(&self.owner)
        .await
        .expect("breaks")
    }

    pub async fn decision_of(&self, run: &str) -> Value {
        let body = self.run_of(run).await;
        let id = body["decision_id"]
            .as_str()
            .unwrap_or_else(|| panic!("no decision: {body}"));
        self.get(&format!("/v1/decisions/{id}")).await
    }

    pub async fn approve(&self, decision: &Value) -> (u16, Value) {
        let path = format!(
            "/v1/decisions/{}/approve",
            decision["decision_id"].as_str().expect("decision id")
        );
        self.post(
            &path,
            Some(json!({
                "proposal_digest": decision["proposal_digest"],
                "account_id": decision["proposal"]["account_id"],
                "environment": decision["proposal"]["environment"],
                "expires_at": decision["expires_at"],
            })),
        )
        .await
    }

    pub async fn clock(&self, run: &str, body: Value) {
        let (status, reply) = self
            .post(&format!("/v1/runs/{run}/clock"), Some(body))
            .await;
        assert_eq!(status, 200, "{reply}");
    }

    /// Stops the session clock when it is about to leave `bar`, so that a drill can act there.
    pub async fn hold_at_bar(&self, bar: i32) {
        self.execute(&format!(
            "CREATE OR REPLACE FUNCTION desk.test_hold() RETURNS trigger LANGUAGE plpgsql AS
               $$ BEGIN IF NEW.bar = {bar} AND OLD.bar < {bar} THEN NEW.paused := true; END IF;
                  RETURN NEW; END $$;
             DROP TRIGGER IF EXISTS test_hold ON desk.run_clock;
             CREATE TRIGGER test_hold BEFORE UPDATE ON desk.run_clock
               FOR EACH ROW EXECUTE FUNCTION desk.test_hold();"
        ))
        .await;
    }

    pub async fn release_hold(&self) {
        self.execute(
            "DROP TRIGGER test_hold ON desk.run_clock; UPDATE desk.run_clock SET paused = false",
        )
        .await;
    }
}

pub async fn start_api(
    database: &str,
    mode: domain::enums::Environment,
    shutdown: CancellationToken,
) -> String {
    let listen: std::net::SocketAddr = format!("127.0.0.1:{}", free_port()).parse().expect("addr");
    let cfg = desk_api::ApiConfig {
        listen,
        database_url: role_url("desk_api", database),
        mode,
        web_dir: None,
        fixtures_dir: repo("fixtures"),
        strategies_dir: repo("strategies"),
        service_token: "acceptance-service-token".into(),
        cookie_secure: false,
        live_trading: false,
    };
    tokio::spawn(async move { desk_api::serve(cfg, shutdown).await.expect("desk-api") });
    let base = format!("http://{listen}");
    for _ in 0..200 {
        if reqwest::get(format!("{base}/v1/health")).await.is_ok() {
            return base;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("desk-api did not start");
}

/// Forwards the research worker's calls to the API and records each `/internal/v1` response, so
/// that they are validated against the contract and the worker's own models.
async fn start_recorder(target: String, shutdown: CancellationToken) -> String {
    use axum::body::Bytes;
    use axum::http::{HeaderMap, Method as HttpMethod, Uri};
    let client = reqwest::Client::new();
    let app = axum::Router::new().fallback(
        move |method: HttpMethod, uri: Uri, headers: HeaderMap, body: Bytes| {
            let (client, target) = (client.clone(), target.clone());
            async move {
                let path = uri.path_and_query().map_or("/", |p| p.as_str()).to_string();
                let mut request = client.request(method.clone(), format!("{target}{path}"));
                for name in ["authorization", "x-desk-tenant", "content-type"] {
                    if let Some(value) = headers.get(name) {
                        request = request.header(name, value);
                    }
                }
                let response = request.body(body).send().await.expect("forward");
                let status = response.status();
                let content_type = response.headers().get("content-type").cloned();
                let bytes = response.bytes().await.expect("forwarded body");
                let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                record(method.as_str(), &path, status.as_u16(), &value);
                let mut out = axum::response::Response::new(axum::body::Body::from(bytes));
                *out.status_mut() = status;
                if let Some(v) = content_type {
                    out.headers_mut().insert("content-type", v);
                }
                out
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("recorder port");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move { shutdown.cancelled().await })
            .await
            .expect("recorder");
    });
    url
}

/// Every response of the run, for `tests/contract/openapi_conformance.py`.
pub fn record(method: &str, path: &str, status: u16, body: &Value) {
    let dir = repo("target/acceptance-responses");
    std::fs::create_dir_all(&dir).expect("record dir");
    let file = dir.join(format!(
        "{}-{}.jsonl",
        env!("CARGO_CRATE_NAME"),
        std::process::id()
    ));
    let line = json!({"method": method, "path": path, "status": status, "body": body});
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .expect("record file");
    writeln!(out, "{line}").expect("record");
}
