//! Team questions (docs/superpowers/specs/2026-12-01-team-questions.md): the autonomous team
//! pauses, the worker stores the question here (`ask`), a person answers through `/v1`
//! (`answer`) and a `run.answer` job resumes the paused thread. A question only resumes the
//! thread with one of its listed options. Paper runs only. Wall-clock times: `now` is a parameter.
use crate::error::StorageError;
use crate::tx::{self, Tx};
use chrono::{DateTime, Duration, Utc};
use domain::error::{ApiError, ErrorCode, Violation};
use domain::ids::{RunId, TenantId};
use futures::FutureExt;
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;

pub const KINDS: [&str; 5] = [
    "question",
    "budget",
    "off_top_strategy",
    "override_objection",
    "lesson",
];

/// What the worker posts (`askTeamQuestion`).
#[derive(Debug, Clone)]
pub struct AskInput {
    pub question_id: String,
    pub kind: String,
    pub question: String,
    pub options: Vec<String>,
    pub default: String,
    pub deadline_s: i64,
    pub plan_digest: Option<String>,
}

/// `listRunQuestions` item (also the answer response).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QuestionDto {
    pub question_id: String,
    pub kind: String,
    pub question: String,
    pub options: Vec<String>,
    pub default: String,
    pub asked_at: DateTime<Utc>,
    pub deadline_at: DateTime<Utc>,
    /// `open` | `answered`
    pub status: &'static str,
    pub answer: Option<String>,
    /// `user` | `timeout`
    pub answered_by: Option<&'static str>,
}

/// `askTeamQuestion` response.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AskDto {
    pub question_id: String,
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timed_out: Option<bool>,
    pub deadline_at: DateTime<Utc>,
}

fn invalid(field: &str, message: &str) -> StorageError {
    StorageError::Api(ApiError {
        violations: vec![Violation {
            field: field.into(),
            message: message.into(),
        }],
        ..ApiError::new(ErrorCode::Validation, message)
    })
}

fn validate(input: &AskInput) -> Result<(), StorageError> {
    if input.question_id.trim().is_empty() || input.question_id.len() > 100 {
        return Err(invalid(
            "question_id",
            "question_id must be 1 to 100 characters.",
        ));
    }
    if !KINDS.contains(&input.kind.as_str()) {
        return Err(invalid("kind", "Unknown question kind."));
    }
    if input.question.trim().is_empty() {
        return Err(invalid("question", "question must not be empty."));
    }
    if !(2..=6).contains(&input.options.len()) || input.options.iter().any(|o| o.trim().is_empty())
    {
        return Err(invalid(
            "options",
            "options must be 2 to 6 non-empty strings.",
        ));
    }
    if !input.options.contains(&input.default) {
        return Err(invalid("default", "default must be one of options."));
    }
    if !(1..=3600).contains(&input.deadline_s) {
        return Err(invalid("deadline_s", "deadline_s must be 1 to 3600."));
    }
    Ok(())
}

const COLUMNS: &str = "question_id, kind, question, options, default_answer, asked_at,
                       deadline_at, answer, answered_by";

fn dto(row: &sqlx::postgres::PgRow, now: DateTime<Utc>) -> Result<QuestionDto, StorageError> {
    let options: Value = row.try_get("options")?;
    let options: Vec<String> = serde_json::from_value(options)
        .map_err(|e| StorageError::Conflict(format!("stored options unreadable: {e}")))?;
    let default: String = row.try_get("default_answer")?;
    let deadline_at: DateTime<Utc> = row.try_get("deadline_at")?;
    let answer: Option<String> = row.try_get("answer")?;
    let by: Option<String> = row.try_get("answered_by")?;
    // An unanswered row past its deadline reads as answered with the default (no write).
    let (status, answer, answered_by) = match (answer, by.as_deref()) {
        (Some(a), Some("timeout")) => ("answered", Some(a), Some("timeout")),
        (Some(a), _) => ("answered", Some(a), Some("user")),
        (None, _) if now >= deadline_at => ("answered", Some(default.clone()), Some("timeout")),
        (None, _) => ("open", None, None),
    };
    Ok(QuestionDto {
        question_id: row.try_get("question_id")?,
        kind: row.try_get("kind")?,
        question: row.try_get("question")?,
        options,
        default,
        asked_at: row.try_get("asked_at")?,
        deadline_at,
        status,
        answer,
        answered_by,
    })
}

/// The run's book: 404 when the run is not in this tenant, `LIVE_DISABLED` when not paper.
async fn require_paper_run(t: &mut Tx<'_>, run: RunId) -> Result<(), StorageError> {
    let env: Option<String> =
        sqlx::query_scalar("SELECT environment::text FROM desk.workflow_run WHERE run_id = $1")
            .bind(run.as_uuid())
            .fetch_optional(&mut **t)
            .await?;
    match env.as_deref() {
        None => Err(StorageError::NotFound("run")),
        Some("paper") => Ok(()),
        Some(_) => Err(StorageError::Api(ApiError::new(
            ErrorCode::LiveDisabled,
            "Team questions are paper only; live is disabled.",
        ))),
    }
}

async fn ask_in_tx(
    t: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
    input: &AskInput,
    now: DateTime<Utc>,
) -> Result<AskDto, StorageError> {
    require_paper_run(t, run).await?;
    let deadline_at = now + Duration::seconds(input.deadline_s);
    let inserted = sqlx::query(
        "INSERT INTO desk.team_question (tenant_id, run_id, question_id, kind, question, options,
           default_answer, plan_digest, asked_at, deadline_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) ON CONFLICT DO NOTHING",
    )
    .bind(tenant.as_uuid())
    .bind(run.as_uuid())
    .bind(&input.question_id)
    .bind(&input.kind)
    .bind(&input.question)
    .bind(json!(input.options))
    .bind(&input.default)
    .bind(&input.plan_digest)
    .bind(now)
    .bind(deadline_at)
    .execute(&mut **t)
    .await?
    .rows_affected();
    if inserted == 1 {
        // The timeout job: the worker resumes the team with the default if nobody answered.
        sqlx::query(
            "INSERT INTO desk.research_job (tenant_id, run_id, kind, dedupe_key, payload,
               next_attempt_at)
             VALUES ($1,$2,'run.answer',$3,$4,$5) ON CONFLICT DO NOTHING",
        )
        .bind(tenant.as_uuid())
        .bind(run.as_uuid())
        .bind(format!("timeout:{}", input.question_id))
        .bind(json!({ "question_id": input.question_id, "timed_out": true }))
        .bind(deadline_at)
        .execute(&mut **t)
        .await?;
    }
    // Past the deadline the timeout is written, not just derived: a person's answer and the
    // timeout then race on this one row, so exactly one of them takes effect: an answer whose
    // handler read its clock before the deadline cannot land after the timeout was applied.
    sqlx::query(
        "UPDATE desk.team_question
            SET answer = default_answer, answered_by = 'timeout', answered_at = $3
          WHERE run_id = $1 AND question_id = $2 AND answer IS NULL AND deadline_at <= $3",
    )
    .bind(run.as_uuid())
    .bind(&input.question_id)
    .bind(now)
    .execute(&mut **t)
    .await?;
    let row = sqlx::query(&format!(
        "SELECT {COLUMNS} FROM desk.team_question WHERE run_id = $1 AND question_id = $2"
    ))
    .bind(run.as_uuid())
    .bind(&input.question_id)
    .fetch_one(&mut **t)
    .await?;
    let q = dto(&row, now)?;
    Ok(AskDto {
        question_id: q.question_id,
        status: q.status,
        timed_out: (q.answered_by == Some("timeout")).then_some(true),
        answer: q.answer,
        deadline_at: q.deadline_at,
    })
}

/// `askTeamQuestion`: idempotent on `question_id` (a repeat returns the stored row).
pub async fn ask(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    input: AskInput,
    now: DateTime<Utc>,
) -> Result<AskDto, StorageError> {
    validate(&input)?;
    let input = Arc::new(input);
    tx::with_retry(pool, tenant, move |t| {
        let input = input.clone();
        async move { ask_in_tx(t, tenant, run, &input, now).await }.boxed()
    })
    .await
}

/// `listRunQuestions`, oldest first. 404 when the run is not this tenant's.
pub async fn list(
    t: &mut Tx<'_>,
    run: RunId,
    now: DateTime<Utc>,
) -> Result<Vec<QuestionDto>, StorageError> {
    let exists: Option<i32> =
        sqlx::query_scalar("SELECT 1 FROM desk.workflow_run WHERE run_id = $1")
            .bind(run.as_uuid())
            .fetch_optional(&mut **t)
            .await?;
    if exists.is_none() {
        return Err(StorageError::NotFound("run"));
    }
    let rows = sqlx::query(&format!(
        "SELECT {COLUMNS} FROM desk.team_question WHERE run_id = $1
          ORDER BY asked_at, question_id"
    ))
    .bind(run.as_uuid())
    .fetch_all(&mut **t)
    .await?;
    rows.iter().map(|r| dto(r, now)).collect()
}

fn already_answered() -> StorageError {
    StorageError::Conflict(
        "ALREADY_ANSWERED: the question was answered or its deadline passed.".into(),
    )
}

async fn answer_in_tx(
    t: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
    question_id: &str,
    answer: &str,
    now: DateTime<Utc>,
) -> Result<QuestionDto, StorageError> {
    // Fail closed here too: an answer is only ever taken for a paper run.
    require_paper_run(t, run).await?;
    // A run that has ended cannot use an answer: say so instead of accepting it silently.
    let status: String =
        sqlx::query_scalar("SELECT status FROM desk.workflow_run WHERE run_id = $1")
            .bind(run.as_uuid())
            .fetch_one(&mut **t)
            .await?;
    if matches!(status.as_str(), "Closed" | "Declined" | "Abstained") {
        return Err(StorageError::Conflict(format!(
            "RUN_ENDED: the run is {status}; the question can no longer be answered."
        )));
    }
    let row = sqlx::query(&format!(
        "SELECT {COLUMNS} FROM desk.team_question WHERE run_id = $1 AND question_id = $2
           FOR UPDATE"
    ))
    .bind(run.as_uuid())
    .bind(question_id)
    .fetch_optional(&mut **t)
    .await?;
    let Some(row) = row else {
        // A run that is not this tenant's, or a question that does not exist.
        return Err(StorageError::NotFound("question"));
    };
    let current = dto(&row, now)?;
    if current.status == "answered" {
        return Err(already_answered());
    }
    if !current.options.iter().any(|o| o == answer) {
        return Err(invalid("answer", "answer must be one of the options."));
    }
    let done = sqlx::query(
        "UPDATE desk.team_question SET answer = $3, answered_by = 'user', answered_at = $4
          WHERE run_id = $1 AND question_id = $2 AND answer IS NULL AND deadline_at > $4",
    )
    .bind(run.as_uuid())
    .bind(question_id)
    .bind(answer)
    .bind(now)
    .execute(&mut **t)
    .await?
    .rows_affected();
    if done != 1 {
        return Err(already_answered());
    }
    // Release the question's waiting job now. A run's research jobs are leased in order, so a
    // second job would wait behind it until the deadline; the worker reads the stored answer.
    sqlx::query(
        "UPDATE desk.research_job SET next_attempt_at = now()
          WHERE tenant_id = $1 AND run_id = $2 AND kind = 'run.answer' AND dedupe_key = $3
            AND status = 'pending'",
    )
    .bind(tenant.as_uuid())
    .bind(run.as_uuid())
    .bind(format!("timeout:{question_id}"))
    .execute(&mut **t)
    .await?;
    Ok(QuestionDto {
        status: "answered",
        answer: Some(answer.to_string()),
        answered_by: Some("user"),
        ..current
    })
}

/// `answerRunQuestion`: answered exactly once, in one transaction with the resume job.
pub async fn answer(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    question_id: &str,
    answer: &str,
    now: DateTime<Utc>,
) -> Result<QuestionDto, StorageError> {
    let args = Arc::new((question_id.to_string(), answer.to_string()));
    tx::with_retry(pool, tenant, move |t| {
        let args = args.clone();
        async move { answer_in_tx(t, tenant, run, &args.0, &args.1, now).await }.boxed()
    })
    .await
}
