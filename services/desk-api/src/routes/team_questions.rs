//! Team questions (docs/superpowers/specs/2026-12-01-team-questions.md): the research worker
//! posts a question (`askTeamQuestion`, service token), a signed-in person lists and answers it
//! (`listRunQuestions`, `answerRunQuestion`). Paper runs only; a question never unlocks live.
use crate::extract::{ApiJson, Principal, ServicePrincipal};
use crate::{ApiResult, AppState};
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use domain::ids::RunId;
use serde::Deserialize;
use serde_json::{json, Value};
use storage::team_questions::{self as questions, AskInput};
use storage::tx;
use uuid::Uuid;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/internal/v1/runs/{runId}/questions",
            post(ask_team_question),
        )
        .route("/v1/runs/{runId}/questions", get(list_run_questions))
        .route(
            "/v1/runs/{runId}/questions/{questionId}/answer",
            post(answer_run_question),
        )
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AskRequest {
    question_id: String,
    kind: String,
    question: String,
    options: Vec<String>,
    default: String,
    deadline_s: i64,
    #[serde(default)]
    plan_digest: Option<String>,
}

/// askTeamQuestion
async fn ask_team_question(
    service: ServicePrincipal,
    State(state): State<AppState>,
    Path(run): Path<Uuid>,
    ApiJson(body): ApiJson<AskRequest>,
) -> ApiResult<Json<questions::AskDto>> {
    let input = AskInput {
        question_id: body.question_id,
        kind: body.kind,
        question: body.question,
        options: body.options,
        default: body.default,
        deadline_s: body.deadline_s,
        plan_digest: body.plan_digest,
    };
    let dto = questions::ask(
        &state.pool,
        service.tenant,
        RunId::from_uuid(run),
        input,
        state.clock.now(),
    )
    .await?;
    Ok(Json(dto))
}

/// listRunQuestions
async fn list_run_questions(
    principal: Principal,
    State(state): State<AppState>,
    Path(run): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    principal.require("research:read")?;
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    let items = questions::list(&mut t, RunId::from_uuid(run), state.clock.now()).await?;
    Ok(Json(json!({ "items": items })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerRequest {
    answer: String,
}

/// answerRunQuestion: the same authority as approving a decision (`trade:approve`, a signed-in
/// person; the service token is 401 here).
async fn answer_run_question(
    principal: Principal,
    State(state): State<AppState>,
    Path((run, question)): Path<(Uuid, String)>,
    ApiJson(body): ApiJson<AnswerRequest>,
) -> ApiResult<Json<questions::QuestionDto>> {
    principal.require("trade:approve")?;
    let item = questions::answer(
        &state.pool,
        principal.tenant,
        RunId::from_uuid(run),
        &question,
        &body.answer,
        state.clock.now(),
    )
    .await?;
    Ok(Json(item))
}
