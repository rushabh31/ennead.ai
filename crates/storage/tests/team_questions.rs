//! Team questions (docs/superpowers/specs/2026-12-01-team-questions.md). Handlers run as
//! `desk_api`; the owner pool only seeds and inspects.
use chrono::{DateTime, Duration, Utc};
use domain::enums::{FixtureId, PaceMode, RunVariant};
use domain::error::{ApiError, ErrorCode};
use domain::ids::RunId;
use domain::time::SystemClock;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::research::{self, StartRunInput};
use storage::team_questions::{self as tq, AskInput};
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::{tx, StorageError};

fn repo(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

struct Desk {
    owner: PgPool,
    api: PgPool,
    t: SeededTenant,
    run: RunId,
}

async fn desk(owner: PgPool) -> Desk {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let run = research::start_run(
        &api,
        t.ids.tenant,
        &repo("fixtures"),
        &repo("strategies"),
        StartRunInput {
            mandate_id: t.ids.mandate,
            fixture: FixtureId::EarningsSession,
            variant: RunVariant::FullTeam,
            pace_mode: PaceMode::Seed,
            trigger: "test".into(),
            seed: 42,
            idempotency_key: "run-team-question".into(),
            request_hash: "h".into(),
            evaluation: None,
        },
        &SystemClock,
    )
    .await
    .unwrap()
    .run_id;
    Desk { owner, api, t, run }
}

fn input(id: &str) -> AskInput {
    AskInput {
        question_id: id.into(),
        kind: "question".into(),
        question: "Widen the stop?".into(),
        options: vec!["yes".into(), "no".into()],
        default: "no".into(),
        deadline_s: 600,
        plan_digest: None,
    }
}

fn now() -> DateTime<Utc> {
    "2026-12-01T15:00:00Z".parse().unwrap()
}

fn api_error<T: std::fmt::Debug>(r: Result<T, StorageError>) -> ApiError {
    match r {
        Err(e) => e.into(),
        Ok(v) => panic!("expected an error, got {v:?}"),
    }
}

impl Desk {
    async fn ask(&self, i: AskInput, at: DateTime<Utc>) -> Result<tq::AskDto, StorageError> {
        tq::ask(&self.api, self.t.ids.tenant, self.run, i, at).await
    }
    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn ask_stores_the_question_and_the_timeout_job_once(owner: PgPool) {
    let d = desk(owner).await;
    let a = d.ask(input("q-0000000000000001"), now()).await.unwrap();
    assert_eq!(
        (a.status, a.answer.as_deref(), a.timed_out),
        ("open", None, None)
    );
    assert_eq!(a.deadline_at, now() + Duration::seconds(600));
    // Idempotent: a repeat (even with other text) returns the stored row, no second job.
    let mut other = input("q-0000000000000001");
    other.question = "changed".into();
    other.deadline_s = 5;
    let b = d.ask(other, now() + Duration::seconds(1)).await.unwrap();
    assert_eq!(b, a);
    assert_eq!(d.count("SELECT count(*) FROM desk.team_question").await, 1);
    let (due, payload): (DateTime<Utc>, serde_json::Value) = sqlx::query_as(
        "SELECT next_attempt_at, payload FROM desk.research_job
          WHERE kind = 'run.answer' AND dedupe_key = 'timeout:q-0000000000000001'",
    )
    .fetch_one(&d.owner)
    .await
    .unwrap();
    assert_eq!(due, a.deadline_at);
    assert_eq!(
        payload,
        serde_json::json!({"question_id": "q-0000000000000001", "timed_out": true})
    );
    assert_eq!(
        d.count("SELECT count(*) FROM desk.research_job WHERE kind = 'run.answer'")
            .await,
        1
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn ask_refuses_bad_input_unknown_runs_and_live_runs(owner: PgPool) {
    let d = desk(owner).await;
    let mut bad = input("q-1");
    bad.default = "maybe".into();
    assert_eq!(
        api_error(d.ask(bad, now()).await).code,
        ErrorCode::Validation
    );
    let mut one = input("q-2");
    one.options = vec!["only".into()];
    one.default = "only".into();
    assert_eq!(
        api_error(d.ask(one, now()).await).code,
        ErrorCode::Validation
    );
    let mut seven = input("q-3");
    seven.options = (0..7).map(|i| format!("o{i}")).collect();
    seven.default = "o0".into();
    assert_eq!(
        api_error(d.ask(seven, now()).await).code,
        ErrorCode::Validation
    );
    let mut blank = input("q-4");
    blank.options = vec!["a".into(), " ".into()];
    blank.default = "a".into();
    assert_eq!(
        api_error(d.ask(blank, now()).await).code,
        ErrorCode::Validation
    );
    let mut zero = input("q-5");
    zero.deadline_s = 0;
    assert_eq!(
        api_error(d.ask(zero, now()).await).code,
        ErrorCode::Validation
    );
    let unknown = tq::ask(&d.api, d.t.ids.tenant, RunId::new_v4(), input("q-6"), now()).await;
    assert_eq!(api_error(unknown).code, ErrorCode::NotFound);
    // A run in the live book: refused, nothing stored.
    let live = RunId::new_v4();
    sqlx::query(
        "INSERT INTO desk.workflow_run
         SELECT (jsonb_populate_record(r, jsonb_build_object('run_id', $2::text,
                 'display_id', 'R-9999', 'account_id', $3::text, 'environment', 'live',
                 'idempotency_key', 'live-run'))).*
           FROM desk.workflow_run r WHERE r.run_id = $1",
    )
    .bind(d.run.as_uuid())
    .bind(live.as_uuid())
    .bind(d.t.ids.live_account.as_uuid())
    .execute(&d.owner)
    .await
    .unwrap();
    let refused = tq::ask(&d.api, d.t.ids.tenant, live, input("q-7"), now()).await;
    assert_eq!(api_error(refused).code, ErrorCode::LiveDisabled);
    assert_eq!(d.count("SELECT count(*) FROM desk.team_question").await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn answer_is_recorded_once_with_its_resume_job(owner: PgPool) {
    let d = desk(owner).await;
    d.ask(input("q-a"), now()).await.unwrap();
    let t = d.t.ids.tenant;
    let at = now() + Duration::seconds(30);
    // The job the worker resumes the team on: the question's own, waiting for the deadline.
    const JOB: &str = "SELECT payload, next_attempt_at, clock_timestamp() FROM desk.research_job
          WHERE dedupe_key = 'timeout:q-a' AND kind = 'run.answer'";
    type Job = (serde_json::Value, DateTime<Utc>, DateTime<Utc>);
    let (payload, waiting, before): Job = sqlx::query_as(JOB).fetch_one(&d.owner).await.unwrap();
    assert_eq!(
        payload,
        serde_json::json!({"question_id": "q-a", "timed_out": true})
    );
    assert_eq!(waiting, now() + Duration::seconds(600));
    let item = tq::answer(&d.api, t, d.run, "q-a", "yes", at)
        .await
        .unwrap();
    assert_eq!(
        (item.status, item.answer.as_deref(), item.answered_by),
        ("answered", Some("yes"), Some("user"))
    );
    // The answer releases the question's waiting job (no second job: a run's jobs run in order):
    // it is due from the moment of the answer, not from the deadline, and it is the same job. The
    // worker reads the stored answer, so the row carries it.
    let (payload, released, after): Job = sqlx::query_as(JOB).fetch_one(&d.owner).await.unwrap();
    assert_eq!(
        payload,
        serde_json::json!({"question_id": "q-a", "timed_out": true})
    );
    assert_ne!(released, waiting, "the answer did not release the job");
    assert!(
        before <= released && released <= after,
        "{before} {released} {after}"
    );
    assert_eq!(
        d.count(
            "SELECT count(*) FROM desk.team_question
              WHERE question_id = 'q-a' AND answer = 'yes' AND answered_by = 'user'"
        )
        .await,
        1
    );
    // Exactly once: a second answer (same or different) is refused, no second job.
    for again in ["yes", "no"] {
        let e = api_error(tq::answer(&d.api, t, d.run, "q-a", again, at).await);
        assert_eq!(e.code, ErrorCode::Conflict);
        assert!(e.message.starts_with("ALREADY_ANSWERED"));
    }
    assert_eq!(
        d.count("SELECT count(*) FROM desk.research_job WHERE kind = 'run.answer'")
            .await,
        1
    );
    // The answer is listed, oldest first.
    let mut tx = tx::scoped_snapshot(&d.api, t).await.unwrap();
    let items = tq::list(&mut tx, d.run, at).await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].answered_by, Some("user"));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn answer_validates_option_and_deadline_and_lists_timeouts_lazily(owner: PgPool) {
    let d = desk(owner).await;
    let t = d.t.ids.tenant;
    d.ask(input("q-b"), now()).await.unwrap();
    assert_eq!(
        api_error(tq::answer(&d.api, t, d.run, "q-b", "perhaps", now()).await).code,
        ErrorCode::Validation
    );
    assert_eq!(
        api_error(tq::answer(&d.api, t, d.run, "q-zz", "yes", now()).await).code,
        ErrorCode::NotFound
    );
    assert_eq!(
        api_error(tq::answer(&d.api, t, RunId::new_v4(), "q-b", "yes", now()).await).code,
        ErrorCode::NotFound
    );
    // Past the deadline nothing can be answered; the list reports the default as a timeout.
    let late = now() + Duration::seconds(600);
    let e = api_error(tq::answer(&d.api, t, d.run, "q-b", "yes", late).await);
    assert!(e.message.starts_with("ALREADY_ANSWERED"));
    let mut tx = tx::scoped_snapshot(&d.api, t).await.unwrap();
    let items = tq::list(&mut tx, d.run, late).await.unwrap();
    assert_eq!(
        (
            items[0].status,
            items[0].answer.as_deref(),
            items[0].answered_by
        ),
        ("answered", Some("no"), Some("timeout"))
    );
    // The list derives the timeout and writes nothing: unanswered, before the deadline, the same
    // question is open.
    let mut tx = tx::scoped_snapshot(&d.api, t).await.unwrap();
    assert_eq!(
        tq::list(&mut tx, d.run, now()).await.unwrap()[0].status,
        "open"
    );
    // A repeat ask after the deadline reports the timeout too.
    let again = d.ask(input("q-b"), late).await.unwrap();
    assert_eq!(
        (again.status, again.answer.as_deref(), again.timed_out),
        ("answered", Some("no"), Some(true))
    );
    // That read wrote the timeout, so it stands whatever clock a later reader uses.
    let mut tx = tx::scoped_snapshot(&d.api, t).await.unwrap();
    let after = &tq::list(&mut tx, d.run, now()).await.unwrap()[0];
    assert_eq!(
        (after.status, after.answered_by),
        ("answered", Some("timeout"))
    );
    // A fresh question, unanswered and before its deadline, is open.
    d.ask(input("q-c"), now()).await.unwrap();
    let mut tx = tx::scoped_snapshot(&d.api, t).await.unwrap();
    let open = tq::list(&mut tx, d.run, now()).await.unwrap();
    let states: Vec<_> = open
        .iter()
        .map(|q| (q.question_id.as_str(), q.status))
        .collect();
    assert_eq!(states, [("q-b", "answered"), ("q-c", "open")]);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn questions_are_tenant_scoped_and_roles_are_limited(owner: PgPool) {
    let d = desk(owner).await;
    d.ask(input("q-t"), now()).await.unwrap();
    let other = second_tenant(&d.owner).await;
    let mut tx = tx::scoped_snapshot(&d.api, other.ids.tenant).await.unwrap();
    assert!(matches!(
        tq::list(&mut tx, d.run, now()).await,
        Err(StorageError::NotFound(_))
    ));
    drop(tx);
    assert!(matches!(
        tq::answer(&d.api, other.ids.tenant, d.run, "q-t", "yes", now()).await,
        Err(StorageError::NotFound(_))
    ));
    // RLS: the other tenant's scope sees no rows at all.
    let mut tx = tx::scoped_snapshot(&d.api, other.ids.tenant).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.team_question")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(n, 0);
    drop(tx);
    // The worker and research roles have no access to the table.
    for role in ["desk_worker", "desk_research"] {
        let pool = role_pool(&d.owner, role).await;
        let r = sqlx::query("SELECT 1 FROM desk.team_question")
            .execute(&pool)
            .await;
        assert!(r.is_err(), "{role} must not read desk.team_question");
    }
    // The CHECK on research_job kinds knows run.answer.
    assert_eq!(
        d.count("SELECT count(*) FROM pg_constraint WHERE conname = 'research_job_kind_check' AND pg_get_constraintdef(oid) LIKE '%run.answer%'").await,
        1
    );
}

/// A person's answer and the timeout settle on one row: whichever is recorded first stands, and
/// the other can never also take effect (a stale clock on the answer path does not help it).
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_recorded_timeout_cannot_be_overridden_by_a_late_answer(owner: PgPool) {
    let d = desk(owner).await;
    let t = d.t.ids.tenant;
    d.ask(input("q-r"), now()).await.unwrap();
    let late = now() + Duration::seconds(10_000);
    // the worker's job reads the record past the deadline: the timeout is written
    let timed = d.ask(input("q-r"), late).await.unwrap();
    assert_eq!((timed.status, timed.timed_out), ("answered", Some(true)));
    assert_eq!(
        d.count("SELECT count(*) FROM desk.team_question WHERE answered_by = 'timeout'")
            .await,
        1
    );
    // an answer whose handler captured its clock before the deadline still loses
    let stale = now() + Duration::seconds(1);
    let e = api_error(tq::answer(&d.api, t, d.run, "q-r", "yes", stale).await);
    assert_eq!(e.code, ErrorCode::Conflict);
    assert!(e.message.starts_with("ALREADY_ANSWERED"));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_recorded_answer_is_what_a_late_read_returns(owner: PgPool) {
    let d = desk(owner).await;
    let t = d.t.ids.tenant;
    d.ask(input("q-u"), now()).await.unwrap();
    tq::answer(&d.api, t, d.run, "q-u", "yes", now() + Duration::seconds(1))
        .await
        .unwrap();
    let read = d
        .ask(input("q-u"), now() + Duration::seconds(10_000))
        .await
        .unwrap();
    assert_eq!(
        (read.status, read.answer.as_deref(), read.timed_out),
        ("answered", Some("yes"), None)
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_run_that_has_ended_refuses_an_answer(owner: PgPool) {
    let d = desk(owner).await;
    let t = d.t.ids.tenant;
    d.ask(input("q-e"), now()).await.unwrap();
    sqlx::query("UPDATE desk.workflow_run SET status = 'Abstained' WHERE run_id = $1")
        .bind(d.run.as_uuid())
        .execute(&d.owner)
        .await
        .unwrap();
    let e = api_error(tq::answer(&d.api, t, d.run, "q-e", "yes", now()).await);
    assert_eq!(e.code, ErrorCode::Conflict);
    assert!(e.message.starts_with("RUN_ENDED"));
}
