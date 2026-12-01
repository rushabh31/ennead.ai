//! Fix wave STU: Agent Studio controls. Every access runs as `desk_api`, never the superuser.
use domain::error::ErrorCode;
use domain::ids::ProviderId;
use rust_decimal::Decimal;
use serde_json::{json, Value};
use sqlx::PgPool;
use storage::profiles::{self, ProfileInput};
use storage::providers::{self, CheckResultInput, ProviderInput, ProviderRow};
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::{tx, StorageError};
use uuid::Uuid;

const PROFILE: &str = "paper.challenger";

fn yes(_: ProviderId) -> bool {
    true
}

async fn setup(owner: &PgPool) -> (SeededTenant, PgPool) {
    let t = seeded(owner).await;
    (t, role_pool(owner, "desk_api").await)
}

fn input(method: &str, endpoint: &str) -> ProviderInput {
    serde_json::from_value(json!({"name": "Research team", "type": "OpenAI",
        "endpoint": endpoint, "method": method, "models": "m-one"}))
    .unwrap()
}

async fn save(
    api: &PgPool,
    t: &SeededTenant,
    id: Option<ProviderId>,
    i: ProviderInput,
) -> Result<ProviderRow, StorageError> {
    let mut x = tx::scoped(api, t.ids.tenant).await?;
    let row = providers::save(&mut x, t.ids.tenant, id, &i).await?;
    x.commit().await?;
    Ok(row)
}

fn code(e: StorageError) -> ErrorCode {
    match e {
        StorageError::Api(a) => a.code,
        StorageError::Conflict(_) => ErrorCode::Conflict,
        StorageError::NotFound(_) => ErrorCode::NotFound,
        other => panic!("{other:?}"),
    }
}

fn result(passed: bool, cost: &str) -> CheckResultInput {
    CheckResultInput {
        passed,
        detail: serde_json::Map::new(),
        cost_usd: cost.parse::<Decimal>().unwrap(),
        usage_attempt_ids: vec![],
    }
}

async fn queue_probe(api: &PgPool, t: &SeededTenant, id: ProviderId) -> ProviderRow {
    let mut x = tx::scoped(api, t.ids.tenant).await.unwrap();
    let row = providers::probe_or_queue(&mut x, t.ids.tenant, id, &yes)
        .await
        .unwrap();
    x.commit().await.unwrap();
    row
}

async fn submit(
    api: &PgPool,
    t: &SeededTenant,
    check: Uuid,
    r: CheckResultInput,
) -> Result<providers::ModelCheckDto, StorageError> {
    let mut x = tx::scoped(api, t.ids.tenant).await?;
    let dto = providers::submit_check_result(&mut x, t.ids.tenant, check, &r).await?;
    x.commit().await?;
    Ok(dto)
}

async fn provider(api: &PgPool, t: &SeededTenant, id: ProviderId) -> ProviderRow {
    let mut x = tx::scoped(api, t.ids.tenant).await.unwrap();
    providers::get(&mut x, id).await.unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn plain_http_is_only_for_loopback_and_ollama(owner: PgPool) {
    let (t, api) = setup(&owner).await;
    for ok in [
        "http://localhost:11434",
        "http://127.0.0.1:8080/v1",
        "http://127.8.8.8/v1",
        "http://[::1]:8080/v1",
        "http://ollama:11434",
        "https://api.example.test",
    ] {
        save(&api, &t, None, input("fixture", ok))
            .await
            .unwrap_or_else(|e| panic!("{ok}: {e}"));
    }
    for bad in [
        "http://api.example.test",
        "http://10.0.0.5:11434",
        "http://0.0.0.0/v1",
        "http://localhost.example.test",
        "http://ollama.example.test",
        "ftp://localhost/v1",
    ] {
        let err = save(&api, &t, None, input("fixture", bad))
            .await
            .expect_err(bad);
        assert_eq!(code(err), ErrorCode::Validation, "{bad}");
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_non_fixture_probe_is_queued_and_verifies_only_on_a_pass(owner: PgPool) {
    let (t, api) = setup(&owner).await;
    let id = save(&api, &t, None, input("session", "https://api.example.test"))
        .await
        .unwrap()
        .id;
    let row = queue_probe(&api, &t, id).await;
    assert!(!row.verified);
    let check = row.last_check.expect("queued check");
    assert_eq!(
        (check.kind.as_str(), check.status.as_str()),
        ("provider_probe", "queued")
    );
    let job: (Uuid, String, Value) =
        sqlx::query_as("SELECT run_id, kind, payload FROM desk.research_job WHERE tenant_id = $1")
            .bind(t.ids.tenant.as_uuid())
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(
        job,
        (
            check.check_id,
            "model.check".into(),
            json!({"check_id": check.check_id})
        )
    );

    let done = submit(&api, &t, check.check_id, result(true, "0.0001"))
        .await
        .unwrap();
    assert_eq!(done.status, "passed");
    assert!(done.finished_at.is_some());
    assert!(provider(&api, &t, id).await.verified);
    // The same result again is accepted; a different one is refused.
    submit(&api, &t, check.check_id, result(true, "0.0001"))
        .await
        .unwrap();
    let err = submit(&api, &t, check.check_id, result(false, "0.0001"))
        .await
        .unwrap_err();
    assert_eq!(code(err), ErrorCode::Conflict);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn over_limit_failed_and_stale_results_verify_nothing(owner: PgPool) {
    let (t, api) = setup(&owner).await;
    let id = save(&api, &t, None, input("session", "https://api.example.test"))
        .await
        .unwrap()
        .id;
    let queued = |row: ProviderRow| row.last_check.unwrap().check_id;

    let over = queued(queue_probe(&api, &t, id).await);
    let done = submit(&api, &t, over, result(true, "0.01000001"))
        .await
        .unwrap();
    assert_eq!(done.status, "failed");
    assert_eq!(done.detail["error"], "spend_limit_exceeded");
    submit(&api, &t, over, result(true, "0.01000001"))
        .await
        .unwrap();

    let failed = queued(queue_probe(&api, &t, id).await);
    let done = submit(&api, &t, failed, result(false, "0")).await.unwrap();
    assert_eq!(done.status, "failed");
    assert!(!provider(&api, &t, id).await.verified);

    let negative = queued(queue_probe(&api, &t, id).await);
    let err = submit(&api, &t, negative, result(true, "-1"))
        .await
        .unwrap_err();
    assert_eq!(code(err), ErrorCode::Validation);

    // The connection changed after the probe was queued: the pass is about the old one.
    save(
        &api,
        &t,
        Some(id),
        input("session", "https://other.example.test"),
    )
    .await
    .unwrap();
    submit(&api, &t, negative, result(true, "0")).await.unwrap();
    assert!(!provider(&api, &t, id).await.verified);

    let other = second_tenant(&owner).await;
    let err = submit(&api, &other, negative, result(true, "0"))
        .await
        .unwrap_err();
    assert_eq!(code(err), ErrorCode::NotFound);
}

async fn challenger(api: &PgPool, t: &SeededTenant) -> profiles::RoleProfileDto {
    let mut x = tx::scoped(api, t.ids.tenant).await.unwrap();
    profiles::get(&mut x, PROFILE).await.unwrap()
}

/// The published values, pointed at a new verified session provider.
async fn session_draft(api: &PgPool, t: &SeededTenant) -> (ProviderId, ProfileInput) {
    let id = save(api, t, None, input("session", "https://api.example.test"))
        .await
        .unwrap()
        .id;
    let check = queue_probe(api, t, id).await.last_check.unwrap().check_id;
    submit(api, t, check, result(true, "0")).await.unwrap();
    let published = challenger(api, t).await.published.input;
    let mut draft: ProfileInput = serde_json::from_value(Value::Object(published)).unwrap();
    draft.provider = id.to_string();
    draft.fallback = String::new();
    draft.model = "m-one".into();
    draft.reason = "default".into();
    (id, draft)
}

async fn metered(api: &PgPool, t: &SeededTenant, i: ProfileInput) -> profiles::ProfileTestDto {
    let mut x = tx::scoped(api, t.ids.tenant).await.unwrap();
    let dto = profiles::test_or_queue(&mut x, t.ids.tenant, PROFILE, Some(i), None, &yes)
        .await
        .unwrap();
    x.commit().await.unwrap();
    dto
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_metered_draft_test_stores_the_digest_only_on_a_pass(owner: PgPool) {
    let (t, api) = setup(&owner).await;
    let (_, mut draft) = session_draft(&api, &t).await;
    let queued = metered(&api, &t, draft.clone()).await;
    assert!(!queued.passed);
    let check = queued.check.expect("queued check");
    assert_eq!(
        (check.kind.as_str(), check.status.as_str()),
        ("profile_test", "queued")
    );
    assert!(!challenger(&api, &t).await.draft_tested);
    // `model_check.profile_id` is a uuid column (0008): a text profile id is kept in `detail`.
    let stored: (Option<Uuid>, String) = sqlx::query_as(
        "SELECT profile_id, detail->>'profile_id' FROM desk.model_check WHERE check_id = $1",
    )
    .bind(check.check_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(stored, (None, PROFILE.to_string()));
    // The limit is the per-call cap when none is given.
    let limit: bool = sqlx::query_scalar(
        "SELECT spend_limit_usd = $2::numeric FROM desk.model_check WHERE check_id = $1",
    )
    .bind(check.check_id)
    .bind(&draft.cap)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(limit);
    submit(&api, &t, check.check_id, result(true, &draft.cap))
        .await
        .unwrap();
    assert!(challenger(&api, &t).await.draft_tested);

    // A result for an older draft does not mark the newer one.
    draft.prompt = "Challenge harder.".into();
    let older = metered(&api, &t, draft.clone()).await.check.unwrap();
    draft.prompt = "Challenge hardest.".into();
    metered(&api, &t, draft).await;
    submit(&api, &t, older.check_id, result(true, "0"))
        .await
        .unwrap();
    assert!(!challenger(&api, &t).await.draft_tested);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn revoke_marks_the_published_revision_and_keeps_it_listed(owner: PgPool) {
    let (t, api) = setup(&owner).await;
    let mut x = tx::scoped(&api, t.ids.tenant).await.unwrap();
    let revoked = profiles::revoke(&mut x, t.ids.tenant, PROFILE, "Prompt leaked.")
        .await
        .unwrap();
    assert_eq!(revoked.published.status.as_deref(), Some("revoked"));
    let listed = profiles::list(&mut x, domain::enums::Environment::Paper)
        .await
        .unwrap();
    assert_eq!(listed.len(), 9);
    let err = profiles::revoke(&mut x, t.ids.tenant, PROFILE, "Again.")
        .await
        .unwrap_err();
    assert_eq!(code(err), ErrorCode::Conflict);

    // A new tested draft can be published over it; the revoked revision stays revoked.
    let draft: ProfileInput =
        serde_json::from_value(Value::Object(revoked.published.input)).unwrap();
    let tested = profiles::test_draft(&mut x, t.ids.tenant, PROFILE, Some(draft), None, &yes)
        .await
        .unwrap();
    let published = profiles::publish(&mut x, t.ids.tenant, PROFILE, &tested.draft_digest, &yes)
        .await
        .unwrap();
    assert_eq!(published.published.rev, revoked.published.rev + 1);
    assert_eq!(published.published.status, None);
    let statuses: Vec<String> = sqlx::query_scalar(
        "SELECT status FROM desk.model_profile_version WHERE profile_id = $1 ORDER BY revision",
    )
    .bind(PROFILE)
    .fetch_all(&mut *x)
    .await
    .unwrap();
    assert_eq!(statuses, ["revoked", "published"]);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_disabled_provider_is_not_ready(owner: PgPool) {
    let (t, api) = setup(&owner).await;
    let id = t.ids.providers[0];
    let id: ProviderId = id.to_string().parse().unwrap();
    let mut x = tx::scoped(&api, t.ids.tenant).await.unwrap();
    let row = providers::disable(&mut x, t.ids.tenant, id, "Key leaked.")
        .await
        .unwrap();
    assert!(row.disabled_at.is_some());
    assert_eq!(row.disabled_reason.as_deref(), Some("Key leaked."));
    assert!(!row.ready(&yes));
    let again = providers::disable(&mut x, t.ids.tenant, id, "Again.")
        .await
        .unwrap_err();
    assert_eq!(code(again), ErrorCode::Conflict);
    let probe = providers::probe_or_queue(&mut x, t.ids.tenant, id, &yes)
        .await
        .unwrap_err();
    assert_eq!(code(probe), ErrorCode::Conflict);
    let row = providers::enable(&mut x, t.ids.tenant, id).await.unwrap();
    assert!(row.disabled_at.is_none() && row.disabled_reason.is_none());
    assert!(row.ready(&yes));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn capabilities_are_looked_up_per_model(owner: PgPool) {
    let (t, api) = setup(&owner).await;
    let mut i = input("fixture", "https://api.example.test");
    i.models = "openai-reasoning-demo, openai-basic-demo, unlisted-model".into();
    let id = save(&api, &t, None, i).await.unwrap().id;
    let mut x = tx::scoped(&api, t.ids.tenant).await.unwrap();
    let now = chrono::Utc::now();
    let mut get = Vec::new();
    for model in [
        "openai-reasoning-demo",
        "openai-basic-demo",
        "unlisted-model",
    ] {
        get.push(
            providers::capabilities(&mut x, id, model, now)
                .await
                .unwrap(),
        );
    }
    assert_eq!(
        (get[0].reasoning.kind.as_str(), &get[0].source),
        ("effort", &None)
    );
    assert_eq!(
        (get[1].reasoning.kind.as_str(), &get[1].source),
        ("none", &None)
    );
    assert_eq!(get[1].reasoning.allowed_values, ["default"]);
    assert_eq!(get[2].reasoning.kind, "effort");
    assert_eq!(get[2].source.as_deref(), Some("provider_type_default"));

    // Profile validation follows the model, not only the provider type.
    let published = profiles::get(&mut x, PROFILE)
        .await
        .unwrap()
        .published
        .input;
    let mut draft: ProfileInput = serde_json::from_value(Value::Object(published)).unwrap();
    draft.provider = id.to_string();
    draft.fallback = String::new();
    draft.model = "openai-basic-demo".into();
    draft.reason = "high".into();
    let err = profiles::save_draft(&mut x, t.ids.tenant, PROFILE, &draft)
        .await
        .unwrap_err();
    assert_eq!(code(err), ErrorCode::Validation);
}
