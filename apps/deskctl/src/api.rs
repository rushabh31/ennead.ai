//! Host commands that talk to the public API: `doctor`, `replay`, `receipt`, `reconcile`.
use crate::compose::Compose;
use anyhow::{bail, Context};
use domain::digest::{canonical_digest, sha256_hex};
use domain::enums::{FixtureId, RunStatus, RunVariant};
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;
use tokio::time::{sleep, Instant};
use uuid::Uuid;

const DEFAULT_API: &str = "http://127.0.0.1:8080";
const MAX_SKEW_MS: i64 = 5_000;
/// Workers report in shortly after start.
const DOCTOR_WAIT: Duration = Duration::from_secs(45);
const REPLAY_WAIT: Duration = Duration::from_secs(180);

/// Present only inside the API container (a compose secret).
const API_ROLE_SECRET: &str = "/run/secrets/db_api";

#[derive(Debug, PartialEq)]
enum TokenSource {
    Given(String),
    InProcess,
    ComposeExec,
}

fn token_source(given: Option<String>, api_secret_present: bool) -> TokenSource {
    match given {
        Some(token) => TokenSource::Given(token),
        None if api_secret_present => TokenSource::InProcess,
        None => TokenSource::ComposeExec,
    }
}

pub struct Api {
    http: reqwest::Client,
    base: String,
    token: String,
    /// A token minted by this command is revoked when it ends.
    minted: bool,
}

impl Api {
    /// `DESK_API_TOKEN`, else a one-hour session: minted in this process inside the API
    /// container (it holds the API role's secret), else inside the running API container.
    pub async fn connect(compose: &Compose) -> anyhow::Result<Self> {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        let source = token_source(var("DESK_API_TOKEN"), Path::new(API_ROLE_SECRET).is_file());
        let (token, minted) = match source {
            TokenSource::Given(token) => (token, false),
            TokenSource::InProcess => (
                crate::migrate::mint_session()
                    .await
                    .context("get a session inside the API container")?,
                true,
            ),
            TokenSource::ComposeExec => (
                compose
                    .output(&["exec", "-T", "api", "deskctl", "session-token"])
                    .context("get a session from the running desk (is the stack up?)")?,
                true,
            ),
        };
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()?,
            base: var("DESK_API_URL").unwrap_or_else(|| DEFAULT_API.into()),
            token,
            minted,
        })
    }

    pub async fn close(self) {
        if self.minted {
            // Best effort: the session expires on its own after an hour.
            let _ = self
                .http
                .post(format!("{}/v1/auth/logout", self.base))
                .bearer_auth(&self.token)
                .send()
                .await;
        }
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, String)],
    ) -> anyhow::Result<Value> {
        for _ in 0..30 {
            let mut request = self
                .http
                .request(method.clone(), format!("{}{path}", self.base))
                .bearer_auth(&self.token);
            for (name, value) in headers {
                request = request.header(*name, value);
            }
            if let Some(body) = body {
                request = request.json(body);
            }
            let response = request
                .send()
                .await
                .with_context(|| format!("{method} {path}"))?;
            let status = response.status();
            if status == StatusCode::TOO_MANY_REQUESTS {
                sleep(Duration::from_secs(1)).await;
                continue;
            }
            let text = response.text().await?;
            if !status.is_success() {
                bail!("{method} {path}: HTTP {status}: {text}");
            }
            return serde_json::from_str(&text).with_context(|| format!("{method} {path}: body"));
        }
        bail!("{method} {path}: still rate limited")
    }

    async fn get(&self, path: &str) -> anyhow::Result<Value> {
        self.call(Method::GET, path, None, &[]).await
    }

    /// POST with a fresh `Idempotency-Key`.
    async fn post(&self, path: &str, body: &Value, revision: Option<i64>) -> anyhow::Result<Value> {
        let mut headers = vec![("Idempotency-Key", format!("deskctl-{}", Uuid::new_v4()))];
        if let Some(revision) = revision {
            headers.push(("If-Match", revision.to_string()));
        }
        self.call(Method::POST, path, Some(body), &headers).await
    }

    /// PUT (an idempotent replace: no key needed).
    async fn put(&self, path: &str, body: &Value) -> anyhow::Result<Value> {
        self.call(Method::PUT, path, Some(body), &[]).await
    }

    /// Live accounts of the book (any state): `reconcile` never touches them.
    async fn live_accounts(&self) -> anyhow::Result<Vec<String>> {
        let me = self.get("/v1/me").await?;
        Ok(me["accounts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["environment"] == "live")
            .filter_map(|a| a["account_id"].as_str().map(str::to_owned))
            .collect())
    }

    async fn paper_accounts(&self) -> anyhow::Result<Vec<String>> {
        let me = self.get("/v1/me").await?;
        let accounts: Vec<String> = me["accounts"]
            .as_array()
            .context("getMe has no accounts")?
            .iter()
            .filter(|a| a["environment"] == "paper" && a["enabled"] == true)
            .filter_map(|a| a["account_id"].as_str().map(str::to_owned))
            .collect();
        if accounts.is_empty() {
            bail!("no enabled paper account");
        }
        Ok(accounts)
    }
}

fn text<'a>(value: &'a Value, key: &str) -> anyhow::Result<&'a str> {
    value[key]
        .as_str()
        .with_context(|| format!("response has no {key}"))
}

// ---- doctor ---------------------------------------------------------------

#[derive(Debug, PartialEq)]
pub struct Check {
    pub name: String,
    pub healthy: bool,
    pub detail: String,
}

/// One row per item of the health report; anything missing is unhealthy.
pub fn checks(report: &Value) -> Vec<Check> {
    let mut out = Vec::new();
    let mut add = |name: String, healthy: bool, detail: String| {
        out.push(Check {
            name,
            healthy,
            detail,
        })
    };
    let flag = |v: &Value| v.as_bool() == Some(true);
    let word = |v: &Value| v.as_str().unwrap_or("missing").to_owned();
    add(
        "database schema".into(),
        flag(&report["migrations_applied"]),
        format!("version {}", report["schema_version"]),
    );
    match report["fixtures"].as_array().filter(|f| !f.is_empty()) {
        Some(fixtures) => {
            for f in fixtures {
                add(
                    format!("fixture {}", word(&f["fixture"])),
                    flag(&f["ok"]),
                    word(&f["digest"]).chars().take(19).collect(),
                );
            }
        }
        None => add("fixtures".into(), false, "none available".into()),
    }
    // R-G 4: live is judged for consistency, never against fixed "paper" values: an unlocked live
    // installation is healthy when the report agrees with itself. Anything missing or unreadable
    // is a failed check.
    let operator = report["live_trading"].as_bool();
    add(
        "mode".into(),
        // `mode` is the configured DESK_MODE; a live-mode API needs the operator flag.
        report["mode"] == "paper" || (report["mode"] == "live" && operator == Some(true)),
        word(&report["mode"]),
    );
    let gateway = &report["gateway"];
    add(
        "gateway".into(),
        flag(&gateway["capabilities_ok"]),
        if gateway["held"] == false {
            format!(
                "orders go to {}; no worker holds the account until a run starts",
                word(&gateway["kind"])
            )
        } else {
            format!(
                "{}, writer epoch {}",
                word(&gateway["kind"]),
                gateway["writer_epoch"]
            )
        },
    );
    let skew = report["time_skew_ms"].as_i64();
    add(
        "time skew".into(),
        skew.is_some_and(|ms| ms.abs() <= MAX_SKEW_MS),
        format!("{} ms", report["time_skew_ms"]),
    );
    add(
        "market feed".into(),
        flag(&report["feed"]["healthy"]),
        word(&report["feed"]["kind"]),
    );
    add(
        "stream lag".into(),
        report["stream_lag_ms"].is_number(),
        format!("{} ms", report["stream_lag_ms"]),
    );
    match report["model_routes"].as_array().filter(|r| !r.is_empty()) {
        Some(routes) => {
            for r in routes {
                add(
                    format!("model route {}", word(&r["provider"])),
                    flag(&r["healthy"]),
                    r["reason"].as_str().unwrap_or_default().to_owned(),
                );
            }
        }
        None => add("model routes".into(), false, "none configured".into()),
    }
    for (key, name) in [
        ("research_worker", "research worker"),
        ("account_worker", "account worker"),
    ] {
        let worker = &report[key];
        add(
            name.into(),
            flag(&worker["healthy"]),
            format!(
                "last heartbeat {}",
                worker["last_heartbeat_at"].as_str().unwrap_or("never")
            ),
        );
    }
    // The live mode is stated as it is (off, exits_only or full). It is consistent when the block
    // repeats the operator flag and says `full` exactly when the flag is on (flag off: `off`, or
    // `exits_only` while live exposure remains).
    let live = &report["live"];
    let live_mode = live["mode"].as_str();
    let ready = live["live_ready"].as_bool();
    let mode_agrees = match (operator, live["operator_enabled"].as_bool(), live_mode) {
        (Some(flag), Some(stated), Some(mode)) if flag == stated => match mode {
            "full" => flag,
            "exits_only" | "off" => !flag,
            _ => false,
        },
        _ => false,
    };
    let state = |v: Option<bool>, yes: &str, no: &str| match v {
        Some(true) => yes.to_owned(),
        Some(false) => no.to_owned(),
        None => "missing".to_owned(),
    };
    add(
        "live mode".into(),
        mode_agrees && ready.is_some(),
        format!(
            "{}, operator flag {}, live access {}",
            word(&live["mode"]),
            state(operator, "on", "off"),
            state(ready, "ready", "not ready"),
        ),
    );
    // Egress to the live venue is enabled exactly when the flag is on and live access is ready.
    let egress = report["egress"]["live"].as_str();
    let egress_agrees = match (egress, operator, ready) {
        (Some("enabled"), Some(flag), Some(ready)) => flag && ready,
        (Some("disabled"), Some(flag), Some(ready)) => !(flag && ready),
        _ => false,
    };
    add(
        "live egress".into(),
        egress_agrees,
        word(&report["egress"]["live"]),
    );
    out
}

/// The report's rows plus the live worker, venue break, build and baseline rows. The baseline
/// comes from `GET /v1/live-access`; a read that fails leaves it unknown, which is not healthy
/// once live access is ready.
async fn doctor_rows(api: &Api) -> anyhow::Result<Vec<Check>> {
    let report = api.get("/v1/admin/health-report").await?;
    let access = api.get("/v1/live-access").await.ok();
    let mut rows = checks(&report);
    rows.extend(crate::live::worker_rows(&report));
    rows.push(crate::live::baseline_row(&report, access.as_ref()));
    Ok(rows)
}

/// `deskctl worker-health`: true when the live worker, venue break and build rows are healthy.
pub async fn worker_health(api: &Api) -> anyhow::Result<bool> {
    let report = api.get("/v1/admin/health-report").await?;
    Ok(crate::live::worker_health(&report))
}

/// `deskctl live revoke`: revokes live authority through the existing endpoint. There is no
/// unlock command: only a person types GO LIVE in the app.
pub async fn revoke_live(api: &Api, reason: &str) -> anyhow::Result<()> {
    let view = api
        .post("/v1/live-access/revoke", &json!({"reason": reason}), None)
        .await?;
    println!(
        "live authority revoked: unlocked {}, live ready {}, revoked at {}",
        view["unlocked"],
        view["live_ready"],
        view["revoked_at"].as_str().unwrap_or("unknown")
    );
    eprintln!(
        "Revoke cancels entries not yet filled and keeps stops and exits routing. It does not sell \
         positions. To stop everything: turn the flag off, then stop the live worker (see \
         docs/runbooks/live.md)."
    );
    Ok(())
}

pub async fn doctor(api: &Api) -> anyhow::Result<bool> {
    let deadline = Instant::now() + DOCTOR_WAIT;
    let rows = loop {
        let rows = doctor_rows(api).await?;
        if rows.iter().all(|c| c.healthy) || Instant::now() >= deadline {
            break rows;
        }
        sleep(Duration::from_secs(2)).await;
    };
    let width = rows.iter().map(|c| c.name.len()).max().unwrap_or(0);
    for c in &rows {
        let status = if c.healthy { "ok" } else { "UNHEALTHY" };
        println!("{:width$}  {status:9}  {}", c.name, c.detail);
    }
    Ok(rows.iter().all(|c| c.healthy))
}

// ---- replay ---------------------------------------------------------------

/// Event and receipt keys that carry economics. Everything else (identifiers, display numbers,
/// digests, wall-clock timestamps, account balances) is left out of the replay digest.
const ECONOMIC_KEYS: &[&str] = &[
    "average_entry_price",
    "bar",
    "broker_cash_after_fills",
    "broker_cash_change",
    "broker_fees",
    "cash_reservation",
    "command",
    "confirmed_qty",
    "disposition",
    "entry_basis",
    "entry_reservation",
    "execution_id",
    "exit_proceeds",
    "fee",
    "fees",
    "filled_qty",
    "gross_realized",
    "held_qty",
    "instrument_id",
    "kind",
    "leaves_qty",
    "llm_allocated",
    "llm_direct",
    "llm_total",
    "minute_et",
    "net_contribution",
    "occurred_at",
    "open_quantity",
    "opening_broker_cash",
    "other_allocated",
    "price",
    "qty",
    "quantity",
    "reason_code",
    "rule",
    "shares",
    "side",
    "status",
    "strategy_version",
    "type",
    "unique_executions",
];

/// The simulator's execution ids repeat across runs, so storage may qualify one as
/// `E1@<intent id>`: the qualifier is an infrastructure id.
fn scalar(key: &str, value: &Value) -> Value {
    match value.as_str() {
        Some(id) if key == "execution_id" => json!(id.split('@').next().unwrap_or(id)),
        _ => value.clone(),
    }
}

/// Keeps economic scalars (and the containers that lead to them).
pub fn economics(value: &Value) -> Option<Value> {
    match value {
        Value::Object(map) => {
            let kept: serde_json::Map<String, Value> = map
                .iter()
                .filter_map(|(k, v)| match v {
                    Value::Object(_) | Value::Array(_) => economics(v).map(|v| (k.clone(), v)),
                    _ => ECONOMIC_KEYS
                        .contains(&k.as_str())
                        .then(|| (k.clone(), scalar(k, v))),
                })
                .collect();
            (!kept.is_empty()).then_some(Value::Object(kept))
        }
        Value::Array(items) => {
            let kept: Vec<Value> = items.iter().filter_map(economics).collect();
            (!kept.is_empty()).then_some(Value::Array(kept))
        }
        _ => None,
    }
}

/// The economic event list of a run and the digest two replays of one seed share.
///
/// Events are put in a canonical order first: by event time, then producer, keeping each
/// producer's own seq order (a stable sort). The research worker and the account worker append
/// concurrently, so seq order across producers depends on scheduling (T2-S7: a bar-15
/// `position.reviewed` interleaving with the bar-13 protective replace); that interleaving is
/// not economic, while every event time and each producer's sequence are, and stay in the digest.
pub fn economic_digest(events: &[Value], receipt: &Value) -> (Vec<Value>, String) {
    let at = |e: &Value| {
        let raw = e["occurred_at"].as_str().unwrap_or_default();
        (
            chrono::DateTime::parse_from_rfc3339(raw).ok(),
            raw.to_string(),
        )
    };
    let mut ordered: Vec<&Value> = events.iter().collect();
    ordered.sort_by(|a, b| {
        (at(a), a["producer"].as_str().unwrap_or_default())
            .cmp(&(at(b), b["producer"].as_str().unwrap_or_default()))
    });
    let lines: Vec<Value> = ordered.into_iter().filter_map(economics).collect();
    let digest = canonical_digest(&json!({"events": lines, "receipt": economics(receipt)}));
    (lines, digest)
}

/// The replay mandate. A replay that answers the decision itself (`--approve-stop` /
/// `--approve-target2`) needs every proposal reviewed (wire value `review`, i.e. the decision is
/// `approval_required`); otherwise the mandate authorizes paper entries on its own.
fn replay_mandate(name: String, review: bool) -> Value {
    json!({
        "name": name, "capital": "2050.00", "planned_loss": "25.00", "stress_limit": "55.00",
        "daily_loss": "100.00", "daily_model_budget": "3.00", "strategy": "Event continuation",
        "authority": if review { "review" } else { "auto_paper" },
    })
}

/// `replay --approve-stop <price> --approve-target2 <price>` (Ennead_8 A §5.4): the plan point the
/// operator approves. An omitted flag keeps the crew's value on that axis.
#[derive(Debug, Clone, Default)]
pub struct PlanChoice {
    pub stop: Option<domain::Decimal>,
    pub target2: Option<domain::Decimal>,
}

fn decimal_of(value: &Value, what: &str) -> anyhow::Result<Option<domain::Decimal>> {
    match value {
        Value::Null => Ok(None),
        Value::String(s) => {
            Ok(Some(s.parse().with_context(|| {
                format!("plan options: {what} {s:?} is not a decimal")
            })?))
        }
        other => bail!("plan options: {what} is not a decimal string: {other}"),
    }
}

/// The exact grid point of `getPlanOptions` for `choice`. Never clamps: a value off the grid, or
/// a Target 2 for a decision without one, is an error. Prices compare as Decimal, and the point's
/// own strings are what gets sent.
pub fn pick_point<'a>(options: &'a Value, choice: &PlanChoice) -> anyhow::Result<&'a Value> {
    if options["editable"] != true {
        bail!(
            "the decision's plan cannot be changed: {}",
            options["not_editable_reason"]
                .as_str()
                .unwrap_or("not editable")
        );
    }
    let crew = &options["crew"];
    let stop = match choice.stop {
        Some(stop) => stop,
        None => decimal_of(&crew["stop_trigger"], "crew stop")?
            .context("plan options: the crew point has no stop")?,
    };
    let target2 = if options["bounds"]["target2"].is_null() {
        if let Some(t2) = choice.target2 {
            bail!("--approve-target2 {t2}: this decision has no Target 2 (its strategy sets none)");
        }
        None
    } else {
        match choice.target2 {
            Some(t2) => Some(t2),
            None => decimal_of(&crew["target2"], "crew target2")?,
        }
    };
    for point in options["points"]
        .as_array()
        .context("plan options have no points")?
    {
        if decimal_of(&point["stop_trigger"], "stop_trigger")? == Some(stop)
            && decimal_of(&point["target2"], "target2")? == target2
        {
            return Ok(point);
        }
    }
    let bounds = &options["bounds"];
    bail!(
        "stop {stop}{} is not a point of the plan grid (stop {}..{} step {}{}); nothing is clamped",
        target2
            .map(|t| format!(" / Target 2 {t}"))
            .unwrap_or_default(),
        bounds["stop"]["min"].as_str().unwrap_or("?"),
        bounds["stop"]["max"].as_str().unwrap_or("?"),
        bounds["stop"]["step"].as_str().unwrap_or("?"),
        if bounds["target2"].is_null() {
            String::new()
        } else {
            format!(
                ", Target 2 {}..{} step {}",
                bounds["target2"]["min"].as_str().unwrap_or("?"),
                bounds["target2"]["max"].as_str().unwrap_or("?"),
                bounds["target2"]["step"].as_str().unwrap_or("?"),
            )
        }
    )
}

/// Approves the run's pending decision at the chosen plan point, as the signed-in operator, with
/// `Idempotency-Key: replay:{seed}:{terms_digest}`. Returns the terms digest approved.
async fn approve_with_plan(
    api: &Api,
    run: &Value,
    seed: i64,
    choice: &PlanChoice,
) -> anyhow::Result<String> {
    let decision_id = text(run, "decision_id")?;
    let options = api
        .get(&format!("/v1/decisions/{decision_id}/plan-options"))
        .await?;
    let point = pick_point(&options, choice)?;
    let digest = text(point, "terms_digest")?.to_string();
    let decision = api.get(&format!("/v1/decisions/{decision_id}")).await?;
    let body = json!({
        "proposal_digest": decision["proposal_digest"],
        "account_id": decision["proposal"]["account_id"],
        "environment": decision["proposal"]["environment"],
        "expires_at": decision["expires_at"],
        "plan_override": {
            "stop_trigger": point["stop_trigger"],
            "target2": point["target2"],
            "terms_digest": digest,
        },
    });
    let disposition = api
        .call(
            Method::POST,
            &format!("/v1/decisions/{decision_id}/approve"),
            Some(&body),
            &[("Idempotency-Key", format!("replay:{seed}:{digest}"))],
        )
        .await?;
    eprintln!(
        "approved stop {} target2 {} ({}; {})",
        point["stop_trigger"].as_str().unwrap_or("?"),
        point["target2"].as_str().unwrap_or("none"),
        point["risk_reward_label"].as_str().unwrap_or("-"),
        disposition["disposition"].as_str().unwrap_or("?"),
    );
    Ok(digest)
}

/// R-H 10: a replay creates a mandate and a run on the paper account. It must never send orders
/// to a real venue, so it runs only while the account's worker is the simulator. A report that
/// does not name the gateway refuses (fail closed).
fn require_simulator(report: &Value) -> anyhow::Result<()> {
    match report["gateway"]["kind"].as_str() {
        Some("simulator") => Ok(()),
        Some(other) => bail!(
            "replay needs the account to route to the simulator, but its gateway is {other}: \
             switch with `deskctl connection switch --to simulator`"
        ),
        None => bail!("replay refused: the health report does not name the account's gateway"),
    }
}

pub async fn replay(
    api: &Api,
    fixture_dir: &Path,
    seed: i64,
    variant: RunVariant,
    plan: Option<PlanChoice>,
) -> anyhow::Result<()> {
    let fixture: FixtureId = fixture_dir
        .file_name()
        .and_then(|n| n.to_str())
        .context("the fixture directory has no name")?
        .parse()?;
    let session = fixture_dir.join("session.json");
    let local = format!(
        "sha256:{}",
        sha256_hex(
            &std::fs::read(&session).with_context(|| format!("read {}", session.display()))?
        )
    );
    let report = api.get("/v1/admin/health-report").await?;
    require_simulator(&report)?;
    let installed = report["fixtures"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|f| f["fixture"] == fixture.as_str())
        .context("the desk does not have this fixture")?;
    if installed["digest"] != local.as_str() {
        bail!(
            "{} differs from the fixture installed in the desk",
            session.display()
        );
    }
    let account = api.paper_accounts().await?.remove(0);

    let suffix = Uuid::new_v4().simple().to_string();
    let name = format!("Replay · seed {seed} · {}", &suffix[..8]);
    let mandate = api
        .post(
            &format!("/v1/accounts/{account}/mandates"),
            &replay_mandate(name, plan.is_some()),
            None,
        )
        .await?;
    let mandate_id = text(&mandate, "mandate_id")?;
    api.post(
        &format!("/v1/mandates/{mandate_id}/activate"),
        &json!({"policy_digest": mandate["policy_digest"]}),
        mandate["revision"].as_i64(),
    )
    .await?;
    let run = api
        .post(
            &format!("/v1/mandates/{mandate_id}/runs"),
            &json!({"fixture": fixture, "variant": variant, "pace_mode": "instant",
                    "trigger": "replay", "seed": seed}),
            None,
        )
        .await?;
    let (run_id, display) = (text(&run, "run_id")?, text(&run, "display_id")?);
    eprintln!("{display} started ({variant}, seed {seed})");

    let deadline = Instant::now() + REPLAY_WAIT;
    // With a plan choice the decision waits for this command (the run clock is held while it is
    // pending): approve it once, at the exact grid point.
    let mut approved: Option<String> = None;
    let receipt = loop {
        let run = api.get(&format!("/v1/runs/{run_id}")).await?;
        let status: RunStatus = serde_json::from_value(run["status"].clone())?;
        if let (Some(choice), None, RunStatus::ReviewReady) = (&plan, &approved, status) {
            approved = Some(approve_with_plan(api, &run, seed, choice).await?);
            continue;
        }
        if status.is_terminal() && status != RunStatus::Closed {
            bail!("{display} ended {status}: {}", run["reason"]);
        }
        if status == RunStatus::Closed {
            let receipt = api.get(&format!("/v1/runs/{run_id}/receipt")).await?;
            if receipt["status"] == "final" {
                break api
                    .get(&format!("/v1/runs/{run_id}/receipt/export"))
                    .await?;
            }
        }
        if Instant::now() >= deadline {
            bail!("{display} did not reach a final receipt (status {status})");
        }
        sleep(Duration::from_millis(500)).await;
    };

    let mut events = Vec::new();
    let mut after = 0;
    loop {
        let page = api
            .get(&format!(
                "/v1/runs/{run_id}/events?format=json&after={after}"
            ))
            .await?;
        let items = page["items"]
            .as_array()
            .context("events page has no items")?;
        let last = page["last_seq"].as_i64().unwrap_or(after);
        events.extend(items.iter().cloned());
        if items.is_empty() || last <= after {
            break;
        }
        after = last;
    }
    let (lines, digest) = economic_digest(&events, &receipt);
    println!("run {display} {fixture} {variant} seed {seed}: Closed, receipt final");
    if let Some(digest) = &approved {
        println!("plan override terms digest: {digest}");
    }
    for line in &lines {
        println!("{line}");
    }
    println!("receipt: {}", economics(&receipt).unwrap_or(Value::Null));
    println!("economic digest: {digest}");
    Ok(())
}

// ---- receipt --------------------------------------------------------------

/// The newest run in a terminal state.
pub fn newest_terminal(runs: &[Value]) -> Option<&Value> {
    runs.iter()
        .filter(|r| {
            serde_json::from_value::<RunStatus>(r["status"].clone())
                .is_ok_and(RunStatus::is_terminal)
        })
        .max_by_key(|r| {
            r["created_at"]
                .as_str()
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        })
}

pub async fn receipt(api: &Api, run: Option<String>) -> anyhow::Result<()> {
    let run_id = match run {
        Some(run) => run,
        None => {
            let mut runs = Vec::new();
            for account in api.paper_accounts().await? {
                let mut cursor: Option<String> = None;
                loop {
                    let mut url = reqwest::Url::parse("http://desk/")?;
                    url.set_path(&format!("/v1/accounts/{account}/runs"));
                    if let Some(cursor) = &cursor {
                        url.query_pairs_mut().append_pair("cursor", cursor);
                    }
                    let query = url.query().map(|q| format!("?{q}")).unwrap_or_default();
                    let page = api.get(&format!("{}{query}", url.path())).await?;
                    runs.extend(page["items"].as_array().into_iter().flatten().cloned());
                    cursor = page["next_cursor"].as_str().map(str::to_owned);
                    if cursor.is_none() {
                        break;
                    }
                }
            }
            let newest = newest_terminal(&runs).context("no finished run yet")?;
            text(newest, "run_id")?.to_owned()
        }
    };
    let export = api
        .get(&format!("/v1/runs/{run_id}/receipt/export"))
        .await?;
    println!("{}", serde_json::to_string_pretty(&export)?);
    Ok(())
}

// ---- reconcile ------------------------------------------------------------

pub async fn reconcile(api: &Api, confirm: bool) -> anyhow::Result<bool> {
    let mut ok = true;
    for account in api.paper_accounts().await? {
        let mut report = api
            .call(
                Method::POST,
                &format!("/v1/admin/accounts/{account}/reconcile"),
                None,
                &[],
            )
            .await?;
        if confirm {
            report = api
                .post(
                    &format!("/v1/admin/accounts/{account}/egress"),
                    &json!({"enable": true,
                            "disposition": "Operator confirmed with deskctl reconcile --confirm."}),
                    None,
                )
                .await?;
        }
        println!("{}", serde_json::to_string_pretty(&report)?);
        ok &= report["balanced"] == true;
    }
    if !confirm {
        eprintln!("egress unchanged; pass --confirm to enable it");
    }
    // R-B 1 / R-H 6: this command reconciles and enables the PAPER account only. Never a
    // real-money venue as a side effect of a restore.
    match api.live_accounts().await {
        Ok(accounts) => {
            for account in accounts {
                eprintln!("{}", live_skipped_notice(&account));
            }
        }
        // Silence here would hide that a live account may exist and stay without egress.
        Err(error) => eprintln!("{}", live_read_failed_notice(&error)),
    }
    Ok(ok)
}

/// What the operator is told when the live accounts could not be listed after `reconcile`.
fn live_read_failed_notice(error: &dyn std::fmt::Display) -> String {
    format!(
        "warning: the live accounts could not be read ({error}): any live account was left \
         alone, its broker egress stays disabled and no live order leaves. Check the live \
         accounts yourself before enabling anything."
    )
}

/// What the operator is told about a live account that `reconcile` left alone.
fn live_skipped_notice(account: &str) -> String {
    format!(
        "live account {account} was skipped: its broker egress stays disabled, so no live \
         order leaves, exits and stops included. After a restore, compare the books with the \
         broker (`deskctl live-check`, or the broker's own statement), then enable \
         risk-reducing exits yourself: POST /v1/admin/accounts/{account}/reconcile, then \
         POST /v1/admin/accounts/{account}/egress with {{\"enable\": true, \"disposition\": \
         \"<what you compared>\"}} (needs admin:operate). New live entries need GO LIVE again."
    )
}

/// Lifts the pause of one account. The API refuses while egress is disabled, a critical break is
/// open or a written-off venue difference has not been compared again.
pub async fn resume(api: &Api, account: Option<String>, reason: &str) -> anyhow::Result<()> {
    let account = match account {
        Some(account) => account,
        None => match api.paper_accounts().await?.as_slice() {
            [only] => only.clone(),
            several => bail!("pass --account: one of {}", several.join(", ")),
        },
    };
    let resumed = api
        .post(
            &format!("/v1/accounts/{account}/resume"),
            &json!({"reason": reason}),
            None,
        )
        .await?;
    println!("{}", serde_json::to_string_pretty(&resumed)?);
    Ok(())
}

// ---- connection -----------------------------------------------------------

/// Routes the paper account's orders to the venue of the `broker` connection (`simulator` or
/// `alpaca`). The API refuses while anything is open at the venue being left, and for Alpaca
/// unless the paper account can be read.
pub async fn switch_connection(api: &Api, broker: &str, reason: &str) -> anyhow::Result<()> {
    let tiles = api.get("/v1/connections").await?;
    let found = tiles["items"]
        .as_array()
        .context("connection list has no items")?
        .iter()
        .find(|c| c["broker"] == broker)
        .with_context(|| format!("no {broker} connection"))?;
    let id = text(found, "connection_id")?;
    let switched = api
        .post(
            &format!("/v1/connections/{id}/activate"),
            &json!({"reason": reason}),
            None,
        )
        .await?;
    println!("{}", serde_json::to_string_pretty(&switched)?);
    if switched["changed"] == true {
        eprintln!(
            "A worker of the new venue takes the account over within a minute; \
             start it with that gateway if it is not running."
        );
    }
    Ok(())
}

// ---- market data ----------------------------------------------------------

/// The Alpaca paper connection's id; never a live one.
fn paper_alpaca(tiles: &Value) -> anyhow::Result<String> {
    let found = tiles["items"]
        .as_array()
        .context("connection list has no items")?
        .iter()
        .find(|c| c["broker"] == "alpaca" && c["environment"] == "paper")
        .context("no paper Alpaca connection")?;
    Ok(text(found, "connection_id")?.to_owned())
}

/// `connection`, else the paper Alpaca connection.
async fn market_connection(api: &Api, connection: Option<String>) -> anyhow::Result<String> {
    if let Some(connection) = connection {
        return Ok(connection);
    }
    paper_alpaca(&api.get("/v1/connections").await?).context("pass --connection")
}

fn paper_setup_draft() -> Value {
    json!({
        "environment": "Paper",
        "alias": "Paper account",
        "ref": "vault:broker/alpaca",
        "endpoint": "https://paper-api.alpaca.markets",
    })
}

/// Saves the Alpaca paper connection's setup (the key files hold the key). A replace, so a rerun
/// changes nothing.
pub async fn save_paper_setup(api: &Api) -> anyhow::Result<()> {
    let id = paper_alpaca(&api.get("/v1/connections").await?)?;
    api.put(&format!("/v1/connections/{id}"), &paper_setup_draft())
        .await?;
    println!("Saved the Alpaca paper setup.");
    Ok(())
}

pub async fn set_universe(
    api: &Api,
    connection: Option<String>,
    symbols: Vec<String>,
    max_quote_age_ms: Option<i32>,
) -> anyhow::Result<()> {
    let id = market_connection(api, connection).await?;
    let mut body = json!({ "symbols": symbols });
    if let Some(age) = max_quote_age_ms {
        body["max_quote_age_ms"] = json!(age);
    }
    let set = api
        .put(&format!("/v1/connections/{id}/market-universe"), &body)
        .await?;
    println!("{}", serde_json::to_string_pretty(&set)?);
    Ok(())
}

pub async fn show_universe(api: &Api, connection: Option<String>) -> anyhow::Result<()> {
    let id = market_connection(api, connection).await?;
    let shown = api
        .get(&format!("/v1/connections/{id}/market-universe"))
        .await?;
    println!("{}", serde_json::to_string_pretty(&shown)?);
    Ok(())
}

pub async fn market_status(api: &Api, connection: Option<String>) -> anyhow::Result<()> {
    let id = market_connection(api, connection).await?;
    let feed = api
        .get(&format!("/v1/connections/{id}/market-feed"))
        .await?;
    println!("{}", serde_json::to_string_pretty(&feed)?);
    Ok(())
}

// ---- breaks ---------------------------------------------------------------

/// The breaks of `account`, or of every paper account and the live account(s). A live account
/// list that cannot be read is warned about, never silently dropped.
async fn break_accounts(api: &Api) -> anyhow::Result<Vec<String>> {
    let mut accounts = api.paper_accounts().await?;
    match api.live_accounts().await {
        Ok(live) => {
            for account in live {
                if !accounts.contains(&account) {
                    accounts.push(account);
                }
            }
        }
        Err(error) => eprintln!(
            "warning: the live accounts could not be read ({error}): the breaks below do not \
             include the live account. Check it yourself."
        ),
    }
    Ok(accounts)
}

/// The breaks of `account`, or of every paper account and the live account.
async fn account_breaks(
    api: &Api,
    account: Option<String>,
    status: &str,
) -> anyhow::Result<Vec<Value>> {
    let accounts = match account {
        Some(account) => vec![account],
        None => break_accounts(api).await?,
    };
    let mut items = Vec::new();
    for account in accounts {
        let page = api
            .get(&format!("/v1/accounts/{account}/breaks?status={status}"))
            .await?;
        items.extend(
            page["items"]
                .as_array()
                .context("break list has no items")?
                .iter()
                .cloned(),
        );
    }
    Ok(items)
}

pub async fn breaks(api: &Api, account: Option<String>, all: bool) -> anyhow::Result<()> {
    let items = account_breaks(api, account, if all { "all" } else { "open" }).await?;
    println!("{}", serde_json::to_string_pretty(&items)?);
    if items.is_empty() {
        eprintln!("no {}breaks", if all { "" } else { "open " });
    }
    Ok(())
}

pub async fn dispose_break(
    api: &Api,
    account: Option<String>,
    break_id: Uuid,
    disposition: &str,
    reason: &str,
) -> anyhow::Result<()> {
    let id = break_id.to_string();
    let found = account_breaks(api, account, "all")
        .await?
        .into_iter()
        .find(|b| b["break_id"] == id.as_str())
        .with_context(|| format!("no break {id}"))?;
    let account = text(&found, "account_id")?;
    let resolved = api
        .post(
            &format!("/v1/accounts/{account}/breaks/{id}/disposition"),
            &json!({"disposition": disposition, "reason": reason}),
            None,
        )
        .await?;
    println!("{}", serde_json::to_string_pretty(&resolved)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dec(s: &str) -> domain::Decimal {
        s.parse().unwrap()
    }

    fn options(t2: bool) -> Value {
        let target2 = |v: &str| if t2 { json!(v) } else { Value::Null };
        let p = |stop: &str, t: &str, d: &str| json!({"stop_trigger": stop, "target2": target2(t), "terms_digest": d, "blocking": false});
        json!({
            "editable": true,
            "crew": p("49.50", "51.10", "sha256:crew"),
            "bounds": {"stop": {"min": "49.45", "max": "49.55", "step": "0.05"},
                       "target2": if t2 { json!({"min": "51.05", "max": "51.10", "step": "0.05"}) } else { Value::Null }},
            "points": if t2 {
                json!([p("49.45", "51.05", "sha256:a"), p("49.45", "51.10", "sha256:b"),
                       p("49.50", "51.05", "sha256:c"), p("49.50", "51.10", "sha256:crew"),
                       p("49.55", "51.05", "sha256:e"), p("49.55", "51.10", "sha256:f")])
            } else {
                json!([p("49.45", "", "sha256:a"), p("49.50", "", "sha256:crew"), p("49.55", "", "sha256:c")])
            },
        })
    }

    #[test]
    fn a_skipped_live_account_is_named_with_the_way_to_enable_exits() {
        let notice = live_skipped_notice("acct-1");
        assert!(
            notice.contains("acct-1") && notice.contains("skipped"),
            "{notice}"
        );
        assert!(
            notice.contains("/v1/admin/accounts/acct-1/egress"),
            "{notice}"
        );
        assert!(notice.contains("exits"), "{notice}");
    }

    #[test]
    fn an_unreadable_live_account_list_is_warned_about_not_skipped_silently() {
        let notice = live_read_failed_notice(&"503 from /v1/me");
        assert!(
            notice.starts_with("warning:") && notice.contains("503 from /v1/me"),
            "{notice}"
        );
        assert!(notice.contains("egress stays disabled"), "{notice}");
    }

    #[test]
    fn replay_runs_only_against_the_simulator() {
        assert!(require_simulator(&json!({"gateway": {"kind": "simulator"}})).is_ok());
        for report in [
            json!({"gateway": {"kind": "alpaca_paper"}}),
            json!({"gateway": {"kind": "alpaca_live"}}),
            json!({"gateway": {}}),
            json!({}),
        ] {
            assert!(require_simulator(&report).is_err(), "{report}");
        }
    }

    #[test]
    fn plan_point_is_the_exact_grid_point() {
        let o = options(true);
        let choice = PlanChoice {
            stop: Some(dec("49.55")),
            target2: Some(dec("51.05")),
        };
        assert_eq!(pick_point(&o, &choice).unwrap()["terms_digest"], "sha256:e");
        // Trailing zeros do not matter; the point's own strings are sent.
        let choice = PlanChoice {
            stop: Some(dec("49.5")),
            target2: Some(dec("51.050")),
        };
        let p = pick_point(&o, &choice).unwrap();
        assert_eq!(p["terms_digest"], "sha256:c");
        assert_eq!(p["stop_trigger"], "49.50");
    }

    #[test]
    fn plan_point_omitted_flag_takes_the_crew_value() {
        let o = options(true);
        let only_stop = PlanChoice {
            stop: Some(dec("49.45")),
            target2: None,
        };
        assert_eq!(
            pick_point(&o, &only_stop).unwrap()["terms_digest"],
            "sha256:b"
        );
        let only_t2 = PlanChoice {
            stop: None,
            target2: Some(dec("51.05")),
        };
        assert_eq!(
            pick_point(&o, &only_t2).unwrap()["terms_digest"],
            "sha256:c"
        );
    }

    #[test]
    fn plan_point_is_never_clamped() {
        let o = options(true);
        for (stop, t2) in [("49.52", "51.10"), ("49.40", "51.10"), ("49.50", "51.20")] {
            let choice = PlanChoice {
                stop: Some(dec(stop)),
                target2: Some(dec(t2)),
            };
            let e = pick_point(&o, &choice).unwrap_err().to_string();
            assert!(
                e.contains("not a point of the plan grid"),
                "{stop}/{t2}: {e}"
            );
        }
        let mut closed = options(true);
        closed["editable"] = json!(false);
        closed["not_editable_reason"] = json!("The decision is approved.");
        let choice = PlanChoice {
            stop: Some(dec("49.50")),
            target2: None,
        };
        assert!(pick_point(&closed, &choice)
            .unwrap_err()
            .to_string()
            .contains("approved"));
    }

    #[test]
    fn plan_point_without_a_final_target() {
        let o = options(false);
        let choice = PlanChoice {
            stop: Some(dec("49.55")),
            target2: None,
        };
        let p = pick_point(&o, &choice).unwrap();
        assert_eq!(p["terms_digest"], "sha256:c");
        assert_eq!(p["target2"], Value::Null);
        let choice = PlanChoice {
            stop: None,
            target2: Some(dec("51.10")),
        };
        let e = pick_point(&o, &choice).unwrap_err().to_string();
        assert!(e.contains("no Target 2"), "{e}");
    }

    fn healthy() -> Value {
        json!({
            "schema_version": 6, "migrations_applied": true,
            "fixtures": [{"fixture": "earnings-session", "digest": "sha256:ab", "ok": true}],
            "mode": "paper", "live_trading": false,
            "live": {"mode": "off", "operator_enabled": false, "live_ready": false},
            "gateway": {"kind": "simulator", "capabilities_ok": true, "writer_epoch": 2},
            "time_skew_ms": 3, "feed": {"kind": "fixture", "healthy": true}, "stream_lag_ms": 0,
            "model_routes": [{"provider": "OpenAI fixture", "healthy": true, "reason": ""}],
            "research_worker": {"last_heartbeat_at": "2026-11-30T00:00:00Z", "healthy": true},
            "account_worker": {"last_heartbeat_at": "2026-11-30T00:00:00Z", "healthy": true},
            "egress": {"live": "disabled", "paper_broker": "simulator"},
        })
    }

    #[test]
    fn healthy_report_passes_and_each_fault_is_named() {
        assert!(checks(&healthy()).iter().all(|c| c.healthy));
        for (pointer, value, name) in [
            ("/migrations_applied", json!(false), "database schema"),
            ("/fixtures/0/ok", json!(false), "fixture earnings-session"),
            ("/time_skew_ms", json!(60_000), "time skew"),
            (
                "/model_routes/0/healthy",
                json!(false),
                "model route OpenAI fixture",
            ),
            ("/account_worker/healthy", json!(false), "account worker"),
            ("/research_worker/healthy", json!(false), "research worker"),
            // Paper installation: live egress cannot be enabled, the flag and the live block
            // must agree, and `full` needs the flag.
            ("/egress/live", json!("enabled"), "live egress"),
            ("/egress/live", json!("on"), "live egress"),
            ("/mode", json!("live"), "mode"),
            ("/mode", json!("sandbox"), "mode"),
            ("/live_trading", json!(true), "live mode"),
            ("/live/mode", json!("full"), "live mode"),
            ("/live/mode", json!("armed"), "live mode"),
            ("/live/operator_enabled", json!(true), "live mode"),
        ] {
            let mut report = healthy();
            *report.pointer_mut(pointer).unwrap() = value;
            let bad: Vec<String> = checks(&report)
                .into_iter()
                .filter(|c| !c.healthy)
                .map(|c| c.name)
                .collect();
            assert_eq!(bad, [name], "{pointer}");
        }
        assert!(checks(&json!({})).iter().all(|c| !c.healthy));
    }

    /// The health report of an installation whose operator set `DESK_LIVE_TRADING=enabled`.
    fn live(ready: bool, egress: &str) -> Value {
        let mut report = healthy();
        report["live_trading"] = json!(true);
        report["live"] = json!({"mode": "full", "operator_enabled": true, "live_ready": ready,
                                "blocked_reason": null});
        report["egress"]["live"] = json!(egress);
        report
    }

    fn unhealthy(report: &Value) -> Vec<String> {
        checks(report)
            .into_iter()
            .filter(|c| !c.healthy)
            .map(|c| c.name)
            .collect()
    }

    #[test]
    fn a_consistent_live_installation_is_healthy_and_its_mode_is_stated() {
        // Unlocked: the flag is on, live access is ready and live egress is enabled.
        let unlocked = live(true, "enabled");
        assert_eq!(unhealthy(&unlocked), [""; 0]);
        let row = |report: &Value| {
            checks(report)
                .into_iter()
                .find(|c| c.name == "live mode")
                .expect("live mode row")
                .detail
        };
        assert_eq!(row(&unlocked), "full, operator flag on, live access ready");
        // The flag is on but GO LIVE has not happened (or expired): egress stays disabled.
        assert_eq!(unhealthy(&live(false, "disabled")), [""; 0]);
        // Flag off with live exposure left: the exits-only supervisor.
        let mut exits_only = healthy();
        exits_only["live"]["mode"] = json!("exits_only");
        assert_eq!(unhealthy(&exits_only), [""; 0]);
        assert_eq!(
            row(&exits_only),
            "exits_only, operator flag off, live access not ready"
        );
        assert_eq!(
            row(&healthy()),
            "off, operator flag off, live access not ready"
        );
    }

    #[test]
    fn an_inconsistent_or_unreadable_live_state_fails_closed() {
        // Egress that does not follow the flag and live access.
        assert_eq!(unhealthy(&live(true, "disabled")), ["live egress"]);
        assert_eq!(unhealthy(&live(false, "enabled")), ["live egress"]);
        // The flag is on but the live block says otherwise.
        for mode in ["off", "exits_only"] {
            let mut report = live(true, "enabled");
            report["live"]["mode"] = json!(mode);
            assert_eq!(unhealthy(&report), ["live mode"], "{mode}");
        }
        // The server could not read the live state: the block is left out.
        let mut unknown = live(true, "enabled");
        unknown.as_object_mut().unwrap().remove("live");
        assert_eq!(unhealthy(&unknown), ["live mode", "live egress"]);
        let mut unknown = healthy();
        unknown.as_object_mut().unwrap().remove("live");
        assert_eq!(unhealthy(&unknown), ["live mode", "live egress"]);
        // An older API without the operator flag.
        let mut old = healthy();
        old.as_object_mut().unwrap().remove("live_trading");
        assert_eq!(unhealthy(&old), ["live mode", "live egress"]);
        // Readiness that cannot be read.
        let mut report = live(true, "enabled");
        report["live"]["live_ready"] = json!("yes");
        assert_eq!(unhealthy(&report), ["live mode", "live egress"]);
    }

    fn event(id: &str, price: &str) -> Value {
        json!({"event_id": id, "run_id": id, "seq": 1, "type": "fill.booked",
               "recorded_at": id, "occurred_at": "2026-11-20T15:11:00Z",
               "payload": {"intent_id": id, "execution_id": format!("E1@{id}"),
                           "quantity": 16, "price": price}})
    }

    #[test]
    fn digest_ignores_identifiers_and_sees_economics() {
        let receipt = |id: &str| {
            json!({"receipt_id": id, "net_contribution": "26.40",
                   "fills": [{"execution_id": format!("E1@{id}"), "price": "50.00"}]})
        };
        let (lines, a) = economic_digest(&[event("a", "50.00")], &receipt("a"));
        let (_, b) = economic_digest(&[event("b", "50.00")], &receipt("b"));
        assert_eq!(a, b);
        assert_eq!(
            lines,
            [
                json!({"type": "fill.booked", "occurred_at": "2026-11-20T15:11:00Z",
                    "payload": {"execution_id": "E1", "quantity": 16, "price": "50.00"}})
            ]
        );
        let (_, c) = economic_digest(&[event("a", "50.05")], &receipt("a"));
        assert_ne!(a, c);
        let (_, d) = economic_digest(&[event("a", "50.00")], &json!({"net_contribution": "1.00"}));
        assert_ne!(a, d);
    }

    fn produced(producer: &str, at: &str, kind: &str) -> Value {
        json!({"producer": producer, "occurred_at": at, "type": kind, "payload": {"qty": 1}})
    }

    /// The research worker and the account worker append concurrently, so their events can
    /// interleave differently in seq order between two replays (T2-S7: a bar-15
    /// `position.reviewed` landing before or after the bar-13 protective replace). That order is
    /// not economic; each producer's own order and every event time are.
    #[test]
    fn digest_ignores_how_concurrent_producers_interleave() {
        let review = produced(
            "research.position_monitor",
            "2026-11-20T15:15:00Z",
            "position.reviewed",
        );
        let replace = produced(
            "account.supervisor",
            "2026-11-20T15:13:00Z",
            "order.submitted",
        );
        let protect = produced(
            "account.supervisor",
            "2026-11-20T15:13:00Z",
            "protection.updated",
        );
        let receipt = json!({"net_contribution": "26.40"});
        let (lines, a) = economic_digest(
            &[review.clone(), replace.clone(), protect.clone()],
            &receipt,
        );
        let (_, b) = economic_digest(
            &[replace.clone(), protect.clone(), review.clone()],
            &receipt,
        );
        assert_eq!(a, b);
        assert_eq!(lines[2]["type"], "position.reviewed", "event time order");
        // Two producers at the same event time: still one canonical order.
        let outcome = produced(
            "research.outcome_reviewer",
            "2026-11-20T15:13:00Z",
            "receipt.published",
        );
        let (_, c) = economic_digest(
            &[outcome.clone(), replace.clone(), protect.clone()],
            &receipt,
        );
        let (_, d) = economic_digest(
            &[replace.clone(), outcome.clone(), protect.clone()],
            &receipt,
        );
        assert_eq!(c, d);
        // One producer's own order is kept: swapping it is a different replay.
        let (_, e) = economic_digest(&[review, protect, replace], &receipt);
        assert_ne!(a, e);
    }

    #[test]
    fn latest_receipt_is_the_newest_finished_run() {
        let run = |id: &str, status: &str, at: &str| json!({"run_id": id, "status": status, "created_at": at});
        let runs = [
            run("old", "Closed", "2026-11-20T15:10:00Z"),
            run("new", "Closed", "2026-11-30T10:00:00.5Z"),
            run("open", "Open", "2026-12-01T10:00:00Z"),
            run("mid", "Abstained", "2026-11-30T10:00:00Z"),
        ];
        assert_eq!(newest_terminal(&runs).unwrap()["run_id"], "new");
        assert!(newest_terminal(&runs[2..3]).is_none());
    }

    #[test]
    fn the_in_container_session_is_used_only_when_no_token_is_set() {
        let token = || Some("t".to_string());
        assert_eq!(token_source(token(), true), TokenSource::Given("t".into()));
        assert_eq!(token_source(token(), false), TokenSource::Given("t".into()));
        assert_eq!(token_source(None, true), TokenSource::InProcess);
        // The host keeps asking the running API container.
        assert_eq!(token_source(None, false), TokenSource::ComposeExec);
    }

    #[test]
    fn paper_setup_selects_the_alpaca_paper_connection_and_never_a_live_one() {
        let tile = |id: &str, broker: &str, env: &str| json!({"connection_id": id, "broker": broker, "environment": env});
        let both = json!({"items": [tile("l", "alpaca", "live"), tile("s", "simulator", "paper"),
                                    tile("p", "alpaca", "paper")]});
        assert_eq!(paper_alpaca(&both).unwrap(), "p");
        let no_paper =
            json!({"items": [tile("l", "alpaca", "live"), tile("s", "simulator", "paper")]});
        assert!(paper_alpaca(&no_paper).is_err());
        let body = paper_setup_draft();
        assert_eq!(body["environment"], "Paper");
        assert_eq!(body["endpoint"], "https://paper-api.alpaca.markets");
    }
}
