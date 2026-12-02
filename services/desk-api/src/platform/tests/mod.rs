//! Task D handler tests: HTTP against a `desk_api` pool, so row-level security is real.
mod admin;
mod connections;
mod discovery; // real desk E
mod fix_breaks;
mod fix_connections;
mod fix_studio;
mod identity;
mod mandates;
mod models;
mod runs;
mod sse;
mod workspace;

use crate::testkit::TestApp;
use axum::http::{Method, StatusCode};
use chrono::{TimeZone, Utc};
use domain::enums::{Environment, RoleKey, TapeKind};
use domain::events::{EventType, TapeDisplay};
use domain::ids::{AccountId, RunId};
use serde_json::{json, Value};
use std::path::PathBuf;
use storage::testkit::{second_tenant, SeededTenant};
use storage::trace::{self, NewEvent};
use storage::tx;
use uuid::Uuid;

pub const RUN_1042: &str = "00000000-0000-4000-8000-000000001042";

pub fn repo_json(path: &str) -> Value {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path);
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

pub fn example(name: &str) -> Value {
    repo_json("contracts/examples/fresh-install.json")[name].clone()
}

/// `actual` has exactly the keys and values of `expected`; "<...>" placeholders match any value.
/// A mandate `policy` example lists only some keys.
pub fn assert_example(actual: &Value, expected: &Value, path: &str) {
    match expected {
        Value::String(s) if s.starts_with('<') => assert!(!actual.is_null(), "{path}: null"),
        Value::Object(want) => {
            let got = actual
                .as_object()
                .unwrap_or_else(|| panic!("{path}: not an object: {actual}"));
            if !path.ends_with(".policy") {
                let mut a: Vec<&String> = got.keys().collect();
                let mut b: Vec<&String> = want.keys().filter(|k| !k.starts_with('$')).collect();
                a.sort();
                b.sort();
                assert_eq!(a, b, "{path}: keys");
            }
            for (k, v) in want.iter().filter(|(k, _)| !k.starts_with('$')) {
                assert_example(&got[k], v, &format!("{path}.{k}"));
            }
        }
        Value::Array(want) => {
            let got = actual
                .as_array()
                .unwrap_or_else(|| panic!("{path}: not an array: {actual}"));
            assert_eq!(got.len(), want.len(), "{path}: length");
            for (i, (a, e)) in got.iter().zip(want).enumerate() {
                assert_example(a, e, &format!("{path}[{i}]"));
            }
        }
        other => assert_eq!(actual, other, "{path}"),
    }
}

/// Status and body of a request made with another session token.
pub async fn as_token(
    app: &TestApp,
    token: &str,
    method: Method,
    path: &str,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let auth = format!("Bearer {token}");
    let mut all = headers.to_vec();
    all.push(("authorization", &auth));
    app.request(method, path, body, &all).await
}

pub async fn other_tenant(app: &TestApp) -> SeededTenant {
    second_tenant(&app.pool).await
}

pub async fn activity_messages(app: &TestApp) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT message FROM desk.activity WHERE tenant_id = $1 ORDER BY activity_id",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .fetch_all(&app.pool)
    .await
    .unwrap()
}

/// Runs SQL on the owner pool with `$1` bound to the seeded tenant.
pub async fn owner_sql(app: &TestApp, sql: &str) {
    sqlx::query(sql)
        .bind(app.seeded.ids.tenant.as_uuid())
        .execute(&app.pool)
        .await
        .unwrap_or_else(|e| panic!("{e}: {sql}"));
}

pub struct RunSpec {
    pub run: Uuid,
    pub display_id: &'static str,
    pub account: AccountId,
    pub environment: Environment,
    pub mandate: Uuid,
}

impl RunSpec {
    pub fn r1042(t: &SeededTenant) -> Self {
        Self {
            run: RUN_1042.parse().unwrap(),
            display_id: "R-1042",
            account: t.ids.paper_account,
            environment: Environment::Paper,
            mandate: t.ids.mandate.as_uuid(),
        }
    }
}

/// A run at bar 10 awaiting approval, with the pins of the published profiles.
pub async fn insert_run(app: &TestApp, t: &SeededTenant, s: &RunSpec) -> RunId {
    let tenant = t.ids.tenant.as_uuid();
    let rows: Vec<(String, String, i32, String, String, Vec<String>)> = sqlx::query_as(
        "SELECT v.role, v.profile_id, v.revision, p.provider_type, v.model, v.tools
           FROM desk.model_profile_version v JOIN desk.model_provider p USING (tenant_id, provider_id)
          WHERE v.tenant_id = $1 AND v.status = 'published'",
    )
    .bind(tenant)
    .fetch_all(&app.pool)
    .await
    .unwrap();
    let mut pins: Vec<(i16, Value)> = rows
        .into_iter()
        .map(
            |(role, profile_id, revision, provider_type, model, tools)| {
                let index = role.parse::<RoleKey>().unwrap().index();
                (
                    index,
                    json!({"role": role, "profile_id": profile_id, "revision": revision,
                       "provider_type": provider_type, "model": model, "tools": tools}),
                )
            },
        )
        .collect();
    pins.sort_by_key(|(i, _)| *i);
    let pins: Vec<Value> = pins.into_iter().map(|(_, p)| p).collect();
    let mut t = tx::scoped(&app.pool, t.ids.tenant).await.unwrap();
    sqlx::query(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment, mandate_id,
           mandate_revision, variant, fixture, trigger, status, profile_pins, idempotency_key,
           request_hash, created_at)
         VALUES ($1,$2,$3,$4,$5::desk.environment,$6,1,'full_team','earnings-session','manual',
           'Review ready',$7,$8,'h','2026-11-20T15:10:00Z')",
    )
    .bind(tenant)
    .bind(s.run)
    .bind(s.display_id)
    .bind(s.account.as_uuid())
    .bind(s.environment.as_str())
    .bind(s.mandate)
    .bind(Value::Array(pins))
    .bind(s.run.to_string())
    .execute(&mut *t)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar, pace_mode, awaiting)
         VALUES ($1,$2,'simulated','2026-11-20T15:00:00Z',10,'seed','approval')",
    )
    .bind(tenant)
    .bind(s.run)
    .execute(&mut *t)
    .await
    .unwrap();
    t.commit().await.unwrap();
    RunId::from_uuid(s.run)
}

/// Appends one event; `bar` gives it a tape display block.
pub async fn append(
    app: &TestApp,
    run: RunId,
    key: &str,
    event_type: EventType,
    producer: &str,
    display: Option<TapeDisplay>,
) -> i64 {
    let tenant = app.seeded.ids.tenant;
    let mut t = tx::scoped(&app.pool, tenant).await.unwrap();
    let out = trace::append(
        &mut t,
        tenant,
        NewEvent {
            run_id: run,
            account_id: app.seeded.ids.paper_account,
            environment: Environment::Paper,
            decision_id: None,
            event_type,
            producer: producer.into(),
            producer_key: key.into(),
            occurred_at: Utc.with_ymd_and_hms(2026, 11, 20, 15, 10, 0).unwrap(),
            parent_event_ids: vec![],
            causation_id: None,
            strategy_version: None,
            evidence_refs: vec![],
            summary: key.into(),
            payload: json!({}),
            tape: display.is_some(),
            display,
        },
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
    out.seq
}

pub fn tape(bar: u32, role: i16) -> TapeDisplay {
    TapeDisplay {
        bar,
        role,
        kind: TapeKind::Observe,
        title: format!("Bar {bar}"),
        detail: "Detail".into(),
        qty: 0,
        price: "0".parse().unwrap(),
    }
}

/// R-1042 as a fresh install shows it, except the decision (task B2) and the candidates (task A):
/// run.created, the seven research tape events and their fixture usage.
pub async fn seed_r1042(app: &TestApp) -> RunId {
    let spec = RunSpec::r1042(&app.seeded);
    let run = insert_run(app, &app.seeded, &spec).await;
    append(app, run, "created", EventType::RunCreated, "api", None).await;
    let fx = repo_json("fixtures/earnings-session/session.json");
    let tenant = app.seeded.ids.tenant.as_uuid();
    for role in &RoleKey::ALL[..7] {
        let out = &fx["fixture_provider_outputs"][role.key()]["display"];
        let display = TapeDisplay {
            bar: out["bar"].as_u64().unwrap() as u32,
            role: role.index(),
            kind: out["kind"].as_str().unwrap().parse().unwrap(),
            title: out["title"].as_str().unwrap().into(),
            detail: out["detail"].as_str().unwrap().into(),
            qty: 0,
            price: "0".parse().unwrap(),
        };
        let producer = format!("research.{}", role.key());
        append(
            app,
            run,
            role.key(),
            role.event_type(),
            &producer,
            Some(display),
        )
        .await;
        let meta = &fx["roles"][role.index() as usize];
        let reservation = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO desk.usage_reservation (tenant_id, reservation_id, run_id, role,
               logical_invocation, max_cost_usd, state) VALUES ($1,$2,$3,$4,$4,0.40,'settled')",
        )
        .bind(tenant)
        .bind(reservation)
        .bind(run.as_uuid())
        .bind(role.key())
        .execute(&app.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.usage_attempt (tenant_id, attempt_id, run_id, reservation_id, role,
               logical_invocation, attempt_no, provider_type, route, requested_model, profile_id,
               profile_revision, prompt_digest, requested_at, finality, uncached_input_tokens,
               output_tokens, reported_cost_usd, is_fixture)
             VALUES ($1,$2,$3,$4,$5,$5,1,'openai','fixture','m','p',1,'d',now(),'final',$6,$7,
               $8::numeric,true)",
        )
        .bind(tenant)
        .bind(Uuid::new_v4())
        .bind(run.as_uuid())
        .bind(reservation)
        .bind(role.key())
        .bind(meta["input_tokens"].as_i64().unwrap())
        .bind(meta["output_tokens"].as_i64().unwrap())
        .bind(meta["cost"].as_str().unwrap())
        .execute(&app.pool)
        .await
        .unwrap();
    }
    run
}

/// An internal evaluation account with its own mandate; read endpoints must not show it.
pub async fn insert_evaluation_account(app: &TestApp) -> (Uuid, Uuid) {
    let (account, mandate) = (Uuid::new_v4(), Uuid::new_v4());
    let tenant = app.seeded.ids.tenant.as_uuid();
    sqlx::query(
        "INSERT INTO desk.account (tenant_id, account_id, environment, display_name, account_kind,
           writer_epoch, available_usd, opening_cash_usd, entry_enabled)
         VALUES ($1,$2,'paper','Evaluation','evaluation',1,2050,2050,true)",
    )
    .bind(tenant)
    .bind(account)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment, current_revision,
           active_revision) VALUES ($1,$2,$3,'paper',1,1)",
    )
    .bind(tenant)
    .bind(mandate)
    .bind(account)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.mandate_version (tenant_id, mandate_id, revision, status, name, capital_usd,
           planned_loss_usd, stress_limit_usd, daily_loss_usd, daily_model_budget_usd, authority,
           strategy_version_ids, policy, policy_digest)
         SELECT tenant_id, $2, 1, 'active', 'Evaluation', capital_usd, planned_loss_usd, stress_limit_usd,
           daily_loss_usd, daily_model_budget_usd, authority, strategy_version_ids, policy, policy_digest
           FROM desk.mandate_version WHERE tenant_id = $1 AND mandate_id = $3",
    )
    .bind(tenant)
    .bind(mandate)
    .bind(app.seeded.ids.mandate.as_uuid())
    .execute(&app.pool)
    .await
    .unwrap();
    (account, mandate)
}
