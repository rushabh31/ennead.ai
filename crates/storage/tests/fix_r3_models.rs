//! Round 3, W3-MODELS: the bounded life of a pending usage attempt (R-F F10), provider
//! retargeting (F4), per-model reasoning and probed models (F3) and the stored latency (F13). Everything runs as `desk_api`, so row-level security applies.
use chrono::Utc;
use domain::enums::RoleKey;
use domain::error::{ApiError, ErrorCode};
use domain::ids::{AttemptId, ProviderId, ReservationId, RunId};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use sqlx::PgPool;
use storage::providers::{self, CheckResultInput, ProviderInput, ProviderRow};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::usage::{
    self, AttemptSettle, AttemptStart, Finality, Reconcile, ReconcileFinality, ReserveRequest,
};
use storage::{receipts, settlement, tx, StorageError};

const INV: &str = "coordinator:plan:1";

struct Desk {
    owner: PgPool,
    api: PgPool,
    t: SeededTenant,
}

impl Desk {
    async fn new(owner: PgPool) -> Self {
        let t = seeded(&owner).await;
        let api = role_pool(&owner, "desk_api").await;
        Self { owner, api, t }
    }

    /// A wall-clock run pinned to the seeded `paper.coordinator@1`.
    async fn run(&self, number: u32) -> RunId {
        let id = RunId::from_uuid(
            format!("00000000-0000-4000-8000-{number:012}")
                .parse()
                .unwrap(),
        );
        let ids = &self.t.ids;
        sqlx::query(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at)
             VALUES ($1,$2,$3,$4,'paper',$5,1,'full_team','earnings-session','manual',
               'Researching',
               '[{\"role\":\"coordinator\",\"profile_id\":\"paper.coordinator\",\"revision\":1}]',
               $6,'h',now())",
        )
        .bind(ids.tenant.as_uuid())
        .bind(id.as_uuid())
        .bind(format!("R-{number}"))
        .bind(ids.paper_account.as_uuid())
        .bind(ids.mandate.as_uuid())
        .bind(id.to_string())
        .execute(&self.owner)
        .await
        .unwrap();
        id
    }

    async fn status(&self, run: RunId, status: &str) {
        sqlx::query("UPDATE desk.workflow_run SET status = $2, reason = 'test' WHERE run_id = $1")
            .bind(run.as_uuid())
            .bind(status)
            .execute(&self.owner)
            .await
            .unwrap();
    }

    async fn reserve(&self, run: RunId, max: Decimal) -> Result<ReservationId, StorageError> {
        usage::reserve(
            &self.api,
            self.t.ids.tenant,
            ReserveRequest {
                run_id: run,
                role: RoleKey::Coordinator,
                logical_invocation: INV.into(),
                max_cost: max,
            },
        )
        .await
        .map(|r| r.reservation_id)
    }

    /// A real (not fixture) Groq attempt.
    async fn start(&self, run: RunId, reservation: ReservationId) -> AttemptId {
        usage::start_attempt(
            &self.api,
            self.t.ids.tenant,
            AttemptStart {
                reservation_id: reservation,
                run_id: run,
                role: RoleKey::Coordinator,
                logical_invocation: INV.into(),
                attempt_no: 1,
                provider_type: "groq".into(),
                route: "primary".into(),
                requested_model: "openai/gpt-oss-120b".into(),
                profile_id: "paper.coordinator".into(),
                profile_revision: 1,
                prompt_digest: "sha256:p".into(),
                context_digest: "sha256:c".into(),
                included_source_ids: vec![],
                excluded_source_ids: vec![],
                requested_at: Utc::now(),
                is_fixture: false,
            },
        )
        .await
        .unwrap()
    }

    /// The timeout: billing unknown, so the attempt is pending.
    async fn timed_out(&self, run: RunId, max: Decimal) -> AttemptId {
        let reservation = self.reserve(run, max).await.unwrap();
        let attempt = self.start(run, reservation).await;
        let settle: AttemptSettle = serde_json::from_value(json!({
            "finality": "pending", "raw_usage": null, "provider_request_id": "chatcmpl-1",
            "observed_latency_ms": 1234,
        }))
        .unwrap();
        let out = usage::settle_attempt(&self.api, self.t.ids.tenant, attempt, settle)
            .await
            .unwrap();
        assert_eq!(out.finality, Finality::Pending);
        attempt
    }

    async fn cap(&self, attempt: AttemptId) -> Result<usage::SettleDto, StorageError> {
        usage::cap_pending(&self.api, self.t.ids.tenant, attempt).await
    }

    async fn reconcile(
        &self,
        attempt: AttemptId,
        finality: ReconcileFinality,
        cost: Decimal,
    ) -> Result<usage::SettleDto, StorageError> {
        let r = Reconcile {
            finality,
            cost_usd: cost,
            provider_request_id: Some("chatcmpl-1".into()),
        };
        usage::reconcile_attempt(&self.api, self.t.ids.tenant, attempt, r).await
    }

    /// (settled, reserved)
    async fn budget(&self, scope: &str) -> (Decimal, Decimal) {
        sqlx::query_as("SELECT settled_usd, reserved_usd FROM desk.usage_budget WHERE scope = $1")
            .bind(scope)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    async fn settle_receipt(&self, run: RunId) -> Option<i32> {
        let mut t = tx::scoped(&self.api, self.t.ids.tenant).await.unwrap();
        let out = settlement::settle_receipt(&mut t, self.t.ids.tenant, run)
            .await
            .unwrap();
        t.commit().await.unwrap();
        out
    }

    async fn receipt(&self, run: RunId) -> Value {
        let mut t = tx::scoped(&self.api, self.t.ids.tenant).await.unwrap();
        receipts::latest(&mut t, run).await.unwrap().unwrap()
    }

    /// (source key, amount posted to the model expense account), in posting order.
    async fn charges(&self, attempt: AttemptId) -> Vec<(String, Decimal)> {
        sqlx::query_as(
            "SELECT j.source_key, p.amount FROM desk.journal_transaction j
               JOIN desk.posting p USING (tenant_id, journal_id)
              WHERE j.source_key LIKE $1 AND p.ledger_account = 'expense:research:llm'
              ORDER BY j.source_key",
        )
        .bind(format!("usage:{attempt}%"))
        .fetch_all(&self.owner)
        .await
        .unwrap()
    }
}

fn code(e: StorageError) -> ErrorCode {
    ApiError::from(e).code
}

// ---- F10 --------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_timed_out_groq_attempt_ends_with_a_final_receipt_at_the_capped_charge(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk.run(1).await;
    let attempt = desk.timed_out(run, dec!(0.40)).await;
    // F13: the latency the worker measured is stored.
    let latency: Option<i64> =
        sqlx::query_scalar("SELECT observed_latency_ms FROM desk.usage_attempt")
            .fetch_one(&desk.owner)
            .await
            .unwrap();
    assert_eq!(latency, Some(1234));

    desk.status(run, "Abstained").await;
    assert_eq!(desk.settle_receipt(run).await, Some(1));
    // Unknown billing keeps the receipt provisional and the whole reservation held.
    assert_eq!(desk.receipt(run).await["status"], "provisional");
    assert_eq!(desk.budget("run").await, (dec!(0), dec!(0.40)));

    let pending = usage::list_pending(&desk.api, desk.t.ids.tenant)
        .await
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].attempt_id, attempt);
    assert_eq!(pending[0].cost_basis, None);
    assert!(pending[0].requested_at <= Utc::now());

    // The provider has no cost lookup: the reconciler settles it at the reserved worst case.
    let out = desk.cap(attempt).await.unwrap();
    assert_eq!(
        (out.finality, out.cost.as_deref()),
        (Finality::Final, Some("0.40"))
    );
    assert_eq!(desk.budget("run").await, (dec!(0.40), dec!(0)));
    assert_eq!(desk.budget("day").await, (dec!(0.40), dec!(0)));
    let receipt = desk.receipt(run).await;
    assert_eq!(receipt["status"], "final", "{receipt}");
    assert_eq!(receipt["llm_total"], "0.40");
    assert_eq!(receipt["usage"][0]["cost"], "0.40");
    assert_eq!(receipt["usage"][0]["finality"], "final");
    assert_eq!(receipt["usage"][0]["cost_basis"], "upper_bound");
    assert_eq!(
        desk.charges(attempt).await,
        vec![(format!("usage:{attempt}"), dec!(0.40))]
    );
    let (basis, invoice): (Option<String>, String) =
        sqlx::query_as("SELECT cost_basis, invoice_state FROM desk.usage_attempt")
            .fetch_one(&desk.owner)
            .await
            .unwrap();
    assert_eq!(
        (basis.as_deref(), invoice.as_str()),
        (Some("upper_bound"), "estimated")
    );

    // A replay changes nothing.
    desk.cap(attempt).await.unwrap();
    assert_eq!(desk.budget("run").await, (dec!(0.40), dec!(0)));
    assert_eq!(desk.charges(attempt).await.len(), 1);

    // It stays listed (with its basis) so that a late provider record can correct it.
    let listed = usage::list_pending(&desk.api, desk.t.ids.tenant)
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].cost_basis.as_deref(), Some("upper_bound"));

    // The real figure arrives: the charge is corrected once, by an adjusting journal.
    let out = desk
        .reconcile(attempt, ReconcileFinality::Final, dec!(0.03))
        .await
        .unwrap();
    assert_eq!(out.cost.as_deref(), Some("0.03"));
    assert_eq!(desk.budget("run").await, (dec!(0.03), dec!(0)));
    assert_eq!(desk.budget("day").await, (dec!(0.03), dec!(0)));
    let receipt = desk.receipt(run).await;
    assert_eq!(receipt["status"], "final");
    assert_eq!(receipt["llm_total"], "0.03");
    assert_eq!(receipt["usage"][0].get("cost_basis"), None);
    assert_eq!(receipt["adjustments"].as_array().unwrap().len(), 1);
    assert_eq!(
        desk.charges(attempt).await,
        vec![
            (format!("usage:{attempt}"), dec!(0.40)),
            (format!("usage:{attempt}:adj"), dec!(-0.37)),
        ]
    );
    let err = desk
        .reconcile(attempt, ReconcileFinality::Final, dec!(0.02))
        .await
        .unwrap_err();
    assert_eq!(code(err), ErrorCode::Conflict);
    assert!(usage::list_pending(&desk.api, desk.t.ids.tenant)
        .await
        .unwrap()
        .is_empty());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_capped_attempt_corrected_before_the_run_ends_is_booked_once(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk.run(2).await;
    let attempt = desk.timed_out(run, dec!(0.40)).await;
    desk.cap(attempt).await.unwrap();
    // A running run has no receipt and no journal yet.
    assert!(desk.charges(attempt).await.is_empty());
    desk.reconcile(attempt, ReconcileFinality::Final, dec!(0.05))
        .await
        .unwrap();
    assert_eq!(desk.budget("run").await, (dec!(0.05), dec!(0)));
    desk.status(run, "Abstained").await;
    assert_eq!(desk.settle_receipt(run).await, Some(1));
    assert_eq!(
        desk.charges(attempt).await,
        vec![(format!("usage:{attempt}"), dec!(0.05))]
    );
    assert_eq!(desk.receipt(run).await["llm_total"], "0.05");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_capped_attempt_found_unbilled_is_reversed(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk.run(3).await;
    let attempt = desk.timed_out(run, dec!(0.40)).await;
    desk.status(run, "Abstained").await;
    desk.cap(attempt).await.unwrap();
    let out = desk
        .reconcile(attempt, ReconcileFinality::Failed, dec!(0))
        .await
        .unwrap();
    assert_eq!((out.finality, out.cost), (Finality::FailedUnbilled, None));
    assert_eq!(desk.budget("run").await, (dec!(0), dec!(0)));
    let net: Decimal = desk.charges(attempt).await.iter().map(|(_, a)| *a).sum();
    assert_eq!(net, dec!(0));
    assert_eq!(desk.receipt(run).await["llm_total"], "0.00");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn only_a_pending_attempt_can_be_capped_and_recorded_usage_stays(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk.run(4).await;
    let reservation = desk.reserve(run, dec!(0.40)).await.unwrap();
    let attempt = desk.start(run, reservation).await;
    // in flight: the call may still be answered
    assert_eq!(
        code(desk.cap(attempt).await.unwrap_err()),
        ErrorCode::Conflict
    );
    // A reply with usage but no price for its route: pending, tokens recorded.
    let settle: AttemptSettle = serde_json::from_value(json!({
        "finality": "pending", "raw_usage": {"prompt_tokens": 700, "completion_tokens": 90},
        "normalized": {"uncached_input": 700, "output": 90},
    }))
    .unwrap();
    usage::settle_attempt(&desk.api, desk.t.ids.tenant, attempt, settle)
        .await
        .unwrap();
    desk.cap(attempt).await.unwrap();
    let (input, output, raw): (Option<i64>, Option<i64>, Option<Value>) = sqlx::query_as(
        "SELECT uncached_input_tokens, output_tokens, raw_usage FROM desk.usage_attempt",
    )
    .fetch_one(&desk.owner)
    .await
    .unwrap();
    assert_eq!((input, output), (Some(700), Some(90)));
    assert!(raw.is_some());

    // A billed attempt is never replaced by the upper bound.
    let other = desk.run(5).await;
    let reservation = desk.reserve(other, dec!(0.40)).await.unwrap();
    let billed = desk.start(other, reservation).await;
    let settle: AttemptSettle = serde_json::from_value(json!({
        "finality": "final", "raw_usage": null, "reported_cost": "0.01",
    }))
    .unwrap();
    usage::settle_attempt(&desk.api, desk.t.ids.tenant, billed, settle)
        .await
        .unwrap();
    assert_eq!(
        code(desk.cap(billed).await.unwrap_err()),
        ErrorCode::Conflict
    );
    assert_eq!(
        code(
            desk.reconcile(billed, ReconcileFinality::Final, dec!(0.02))
                .await
                .unwrap_err()
        ),
        ErrorCode::Conflict
    );
}

// ---- F4 ---------------------------------------------------------------------------------------

fn input(name: &str, kind: &str, endpoint: &str, method: &str, models: &str) -> ProviderInput {
    serde_json::from_value(json!({"name": name, "type": kind, "endpoint": endpoint,
        "method": method, "models": models}))
    .unwrap()
}

async fn save(
    desk: &Desk,
    id: Option<ProviderId>,
    i: ProviderInput,
) -> Result<ProviderRow, StorageError> {
    let mut x = tx::scoped(&desk.api, desk.t.ids.tenant).await?;
    let row = providers::save(&mut x, desk.t.ids.tenant, id, &i).await?;
    x.commit().await?;
    Ok(row)
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_connection_published_profiles_use_cannot_be_retargeted(pool: PgPool) {
    let desk = Desk::new(pool).await;
    // The seeded "Groq fixture" row carries paper.outcome_reviewer (and live.outcome_reviewer).
    let groq = desk.t.ids.providers[5];
    const URL: &str = "https://api.groq.com/openai/v1";
    for (what, change) in [
        (
            "credential method",
            input(
                "Groq fixture",
                "Groq",
                URL,
                "session",
                "groq-reasoning-demo",
            ),
        ),
        (
            "endpoint",
            input(
                "Groq fixture",
                "Groq",
                "https://elsewhere.example.test/v1",
                "fixture",
                "groq-reasoning-demo",
            ),
        ),
        (
            "type",
            input(
                "Groq fixture",
                "OpenAI",
                URL,
                "fixture",
                "groq-reasoning-demo",
            ),
        ),
    ] {
        let err = save(&desk, Some(groq), change).await.unwrap_err();
        let StorageError::Conflict(message) = err else {
            panic!("{what}: {err:?}")
        };
        assert!(message.starts_with(providers::IN_USE), "{message}");
        assert!(message.contains("paper.outcome_reviewer"), "{message}");
    }
    let (method, verified): (String, bool) = sqlx::query_as(
        "SELECT credential_method, verified FROM desk.model_provider WHERE provider_id = $1",
    )
    .bind(groq.as_uuid())
    .fetch_one(&desk.owner)
    .await
    .unwrap();
    assert_eq!(
        (method.as_str(), verified),
        ("fixture", true),
        "nothing changed"
    );

    // A name or model list change is still a normal save.
    let renamed = input(
        "Groq demo",
        "Groq",
        URL,
        "fixture",
        "groq-reasoning-demo, other",
    );
    let row = save(&desk, Some(groq), renamed).await.unwrap();
    assert_eq!(row.name, "Groq demo");
    // So is any change to a connection no published profile uses.
    let fresh = save(
        &desk,
        None,
        input(
            "Real Groq",
            "Groq",
            URL,
            "session",
            "llama-3.3-70b-versatile",
        ),
    )
    .await
    .unwrap();
    let moved = input(
        "Real Groq",
        "Groq",
        "https://api.groq.com/openai/v2",
        "vault",
        "llama-3.3-70b-versatile",
    );
    let moved: ProviderInput = serde_json::from_value({
        let mut v = json!({"name": moved.name, "type": "Groq", "endpoint": moved.endpoint,
            "method": "vault", "models": moved.models});
        v["ref"] = json!("vault:workspace/groq");
        v
    })
    .unwrap();
    save(&desk, Some(fresh.id), moved).await.unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_revision_an_open_run_pins_also_keeps_its_connection_in_place(pool: PgPool) {
    let desk = Desk::new(pool).await;
    // paper.coordinator@1 is on the seeded "OpenAI fixture" row; the run pins that revision.
    let openai = desk.t.ids.providers[0];
    let run = desk.run(1).await;
    sqlx::query(
        "UPDATE desk.model_profile_version SET status = 'superseded' WHERE status = 'published'",
    )
    .execute(&desk.owner)
    .await
    .unwrap();
    let real = || {
        input(
            "OpenAI fixture",
            "OpenAI",
            "https://api.openai.com/v1",
            "session",
            "openai-reasoning-demo",
        )
    };
    let err = save(&desk, Some(openai), real()).await.unwrap_err();
    let StorageError::Conflict(message) = err else {
        panic!("{err:?}")
    };
    assert_eq!(
        message.split('.').next().unwrap(),
        format!("{}: paper", providers::IN_USE),
        "{message}"
    );
    assert!(message.contains("paper.coordinator"), "{message}");
    // Once the run has ended nothing published or open uses the connection.
    desk.status(run, "Closed").await;
    let row = save(&desk, Some(openai), real()).await.unwrap();
    assert_eq!((row.method.as_str(), row.verified), ("session", false));
}

// ---- F3 ---------------------------------------------------------------------------------------

#[test]
fn groq_reasoning_is_a_property_of_the_model() {
    let (demo, listed) = providers::model_reasoning("groq", "groq-reasoning-demo");
    assert_eq!((demo.kind.as_str(), listed), ("effort", true));
    let (oss, listed) = providers::model_reasoning("groq", "openai/gpt-oss-120b");
    assert_eq!((oss.kind.as_str(), listed), ("effort", false));
    assert!(oss.accepts("high"));
    // An unknown model: no reasoning control, so only "default" is accepted.
    let (llama, _) = providers::model_reasoning("groq", "llama-3.3-70b-versatile");
    assert_eq!(llama.kind, "none");
    assert!(llama.accepts("default") && !llama.accepts("low"));
    // Other provider types keep their type default.
    assert_eq!(
        providers::model_reasoning("openai", "some-model").0.kind,
        "effort"
    );
}

fn yes(_: ProviderId) -> bool {
    true
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_passed_probe_adds_the_providers_models_after_the_existing_ones(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let tenant = desk.t.ids.tenant;
    let row = save(
        &desk,
        None,
        input(
            "Real Groq",
            "Groq",
            "https://api.groq.com/openai/v1",
            "session",
            "first-model",
        ),
    )
    .await
    .unwrap();
    let mut x = tx::scoped(&desk.api, tenant).await.unwrap();
    assert!(!providers::probe_is_queued(&mut x, row.id).await.unwrap());
    let queued = providers::probe_or_queue(&mut x, tenant, row.id, &yes)
        .await
        .unwrap();
    assert!(providers::probe_is_queued(&mut x, row.id).await.unwrap());
    x.commit().await.unwrap();
    let check = queued.last_check.unwrap().check_id;
    let mut detail = serde_json::Map::new();
    detail.insert(
        "models".into(),
        json!([
            "openai/gpt-oss-120b",
            "first-model",
            "bad,id",
            "",
            42,
            "llama-3.3-70b-versatile"
        ]),
    );
    let result = CheckResultInput {
        passed: true,
        detail,
        cost_usd: Decimal::ZERO,
        usage_attempt_ids: vec![],
    };
    let mut x = tx::scoped(&desk.api, tenant).await.unwrap();
    providers::submit_check_result(&mut x, tenant, check, &result)
        .await
        .unwrap();
    let after = providers::get(&mut x, row.id).await.unwrap();
    assert!(!providers::probe_is_queued(&mut x, row.id).await.unwrap());
    x.commit().await.unwrap();
    assert!(after.verified);
    assert_eq!(
        after.models,
        [
            "first-model",
            "openai/gpt-oss-120b",
            "llama-3.3-70b-versatile"
        ]
    );
}

/// m1 (round-4 invariants review): a reservation of 0.00 (a zero-rate tariff, a per-call cap of
/// 0) has no worst case to charge. The attempt of a real provider with unknown billing is not
/// capped at zero: the cap is refused and the attempt stays pending. A fixture attempt makes no
/// call, so its zero is its real cost and the cap goes through as before.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn unknown_billing_is_never_capped_at_a_zero_reservation(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk.run(7).await;
    let attempt = desk.timed_out(run, dec!(0)).await;
    assert_eq!(
        code(desk.cap(attempt).await.unwrap_err()),
        ErrorCode::Conflict
    );
    let state = "SELECT finality, cost_basis FROM desk.usage_attempt";
    let (finality, basis): (String, Option<String>) =
        sqlx::query_as(state).fetch_one(&desk.owner).await.unwrap();
    assert_eq!((finality.as_str(), basis), ("pending", None));

    sqlx::query("UPDATE desk.usage_attempt SET provider_type = 'fixture'")
        .execute(&desk.owner)
        .await
        .unwrap();
    let capped = desk.cap(attempt).await.unwrap();
    assert_eq!(capped.finality, Finality::Final);
    let (finality, basis): (String, Option<String>) =
        sqlx::query_as(state).fetch_one(&desk.owner).await.unwrap();
    assert_eq!(
        (finality.as_str(), basis.as_deref()),
        ("final", Some("upper_bound"))
    );
}

/// m2 (round-4 invariants review): the credential of an unverified connection is served to its
/// queued probe only while that probe is younger than five minutes. Both the check and the
/// connection are aged together, so the probe is still the one queued "since the last change".
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_queued_probe_asks_for_the_credential_for_five_minutes_only(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let tenant = desk.t.ids.tenant;
    let row = save(
        &desk,
        None,
        input(
            "Real Groq",
            "Groq",
            "https://api.groq.com/openai/v1",
            "session",
            "first-model",
        ),
    )
    .await
    .unwrap();
    let mut x = tx::scoped(&desk.api, tenant).await.unwrap();
    providers::probe_or_queue(&mut x, tenant, row.id, &yes)
        .await
        .unwrap();
    x.commit().await.unwrap();
    let age = |secs: i64| {
        let owner = desk.owner.clone();
        async move {
            for sql in [
                "UPDATE desk.model_provider SET updated_at = now() - make_interval(secs => $1)
                  WHERE provider_id = $2",
                "UPDATE desk.model_check SET created_at = now() - make_interval(secs => $1)
                  WHERE provider_id = $2",
            ] {
                sqlx::query(sql)
                    .bind(secs as f64)
                    .bind(row.id.as_uuid())
                    .execute(&owner)
                    .await
                    .unwrap();
            }
        }
    };
    let served = || async {
        let mut x = tx::scoped_read(&desk.api, tenant).await.unwrap();
        providers::probe_is_queued(&mut x, row.id).await.unwrap()
    };
    age(providers::PROBE_CREDENTIAL_WINDOW_SECS - 30).await;
    assert!(served().await, "a probe under five minutes old is served");
    age(providers::PROBE_CREDENTIAL_WINDOW_SECS + 30).await;
    assert!(!served().await, "a probe over five minutes old is not");
}

/// Round 5, D: an attempt left `in_flight` (a crash between start and settle, a settle that
/// failed) holds its reservation and keeps the receipt provisional. Younger than 15 minutes it
/// may still be answered and is left alone; older, it is listed for the reconciler like a
/// pending one and capped at its reserved upper bound (never zero).
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_stale_in_flight_attempt_is_listed_and_capped_at_its_reservation(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk.run(7).await;
    let reservation = desk.reserve(run, dec!(0.40)).await.unwrap();
    let attempt = desk.start(run, reservation).await;
    let listed = || usage::list_pending(&desk.api, desk.t.ids.tenant);
    let age = |minutes: i32| {
        sqlx::query(
            "UPDATE desk.usage_attempt
                SET requested_at = clock_timestamp() - make_interval(mins => $1)",
        )
        .bind(minutes)
        .execute(&desk.owner)
    };
    age(usage::IN_FLIGHT_GRACE_MINUTES - 1).await.unwrap();
    assert!(
        listed().await.unwrap().is_empty(),
        "it may still be answered"
    );
    assert_eq!(
        code(desk.cap(attempt).await.unwrap_err()),
        ErrorCode::Conflict
    );
    assert_eq!(
        code(
            desk.reconcile(attempt, ReconcileFinality::Final, dec!(0.03))
                .await
                .unwrap_err()
        ),
        ErrorCode::Conflict
    );

    age(usage::IN_FLIGHT_GRACE_MINUTES + 1).await.unwrap();
    let stale = listed().await.unwrap();
    assert_eq!(stale.len(), 1);
    assert_eq!(
        (stale[0].attempt_id, &stale[0].cost_basis),
        (attempt, &None)
    );
    assert_eq!(stale[0].reserved_usd, "0.40");
    // Its billing is unknown: it is never found unbilled (zero) without having been capped.
    assert_eq!(
        code(
            desk.reconcile(attempt, ReconcileFinality::Failed, dec!(0))
                .await
                .unwrap_err()
        ),
        ErrorCode::Conflict
    );
    desk.status(run, "Abstained").await;
    assert_eq!(desk.settle_receipt(run).await, Some(1));
    assert_eq!(desk.receipt(run).await["status"], "provisional");
    assert_eq!(desk.budget("run").await, (dec!(0), dec!(0.40)));

    let out = desk.cap(attempt).await.unwrap();
    assert_eq!(
        (out.finality, out.cost.as_deref()),
        (Finality::Final, Some("0.40"))
    );
    assert_eq!(desk.budget("run").await, (dec!(0.40), dec!(0)));
    let receipt = desk.receipt(run).await;
    assert_eq!(receipt["status"], "final", "{receipt}");
    assert_eq!(receipt["llm_total"], "0.40");
    assert_eq!(receipt["usage"][0]["cost_basis"], "upper_bound");
}

/// A stale in-flight attempt of a real provider with a reservation of 0.00 is refused like a
/// pending one: unknown billing is never capped at zero.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_stale_in_flight_attempt_is_never_capped_at_a_zero_reservation(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk.run(8).await;
    let reservation = desk.reserve(run, dec!(0)).await.unwrap();
    let attempt = desk.start(run, reservation).await;
    sqlx::query(
        "UPDATE desk.usage_attempt
            SET requested_at = clock_timestamp() - make_interval(mins => $1)",
    )
    .bind(usage::IN_FLIGHT_GRACE_MINUTES + 1)
    .execute(&desk.owner)
    .await
    .unwrap();
    assert_eq!(
        code(desk.cap(attempt).await.unwrap_err()),
        ErrorCode::Conflict
    );
    let finality: String = sqlx::query_scalar("SELECT finality FROM desk.usage_attempt")
        .fetch_one(&desk.owner)
        .await
        .unwrap();
    assert_eq!(finality, "in_flight");
}

/// A stale in-flight attempt whose cost is known after all (the fixture's reservation, a
/// provider record) is settled at that cost by the reconciler.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_stale_in_flight_attempt_is_reconciled_at_a_known_cost(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk.run(9).await;
    let reservation = desk.reserve(run, dec!(0.40)).await.unwrap();
    let attempt = desk.start(run, reservation).await;
    sqlx::query(
        "UPDATE desk.usage_attempt
            SET requested_at = clock_timestamp() - make_interval(mins => $1)",
    )
    .bind(usage::IN_FLIGHT_GRACE_MINUTES + 1)
    .execute(&desk.owner)
    .await
    .unwrap();
    let out = desk
        .reconcile(attempt, ReconcileFinality::Final, dec!(0.03))
        .await
        .unwrap();
    assert_eq!(
        (out.finality, out.cost.as_deref()),
        (Finality::Final, Some("0.03"))
    );
    assert_eq!(desk.budget("run").await, (dec!(0.03), dec!(0)));
}
