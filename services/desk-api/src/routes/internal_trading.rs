//! Owner: task B2. The research worker's proposal and abstention calls.
use crate::extract::{ApiJson, ServicePrincipal};
use crate::{ApiResult, AppState};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use domain::enums::RunStatus;
use domain::error::{ApiError, ErrorCode};
use domain::ids::RunId;
use domain::proposal::Proposal;
use serde::Deserialize;
use serde_json::{json, Value};
use storage::decisions::{self, ProposalOutcomeDto, SubmitContext};

/// internal.v1 `abstainRun` defaults: the technical analyst's tape bar.
const ABSTAIN_BAR: u32 = 6;
const ABSTAIN_ROLE: i16 = 2;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/internal/v1/runs/{runId}/proposals", post(submit_proposal))
        .route("/internal/v1/runs/{runId}/abstain", post(abstain_run))
}

/// FIX3-NEWS: the research worker may never propose on or abstain a Market run. The server
/// scored, sized, gated and decided it at start (or abstained it); a model's text can neither
/// advance nor stop that, whatever the worker's version. Refused with 409 before anything else.
/// (The account worker's deadline reaper calls `decisions::abstain` directly and is unaffected.)
async fn refuse_market(
    state: &AppState,
    service: &ServicePrincipal,
    run: RunId,
    action: &str,
) -> ApiResult<()> {
    let mut t = storage::tx::scoped_read(&state.pool, service.tenant).await?;
    if storage::research::is_market_run(&mut t, run).await? {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            format!(
                "The research worker cannot {action} a Market run: the server decided it at start."
            ),
        )
        .into());
    }
    Ok(())
}

#[derive(Deserialize)]
struct ProposalRequest {
    proposal: Proposal,
    sizing_id: String,
    ranking_id: String,
}

/// submitProposal
async fn submit_proposal(
    State(state): State<AppState>,
    service: ServicePrincipal,
    Path(run): Path<RunId>,
    ApiJson(body): ApiJson<Value>,
) -> ApiResult<(StatusCode, Json<ProposalOutcomeDto>)> {
    refuse_market(&state, &service, run, "propose on").await?;
    let body = ProposalRequest::deserialize(&body)
        .map_err(|e| ApiError::new(ErrorCode::Validation, format!("Invalid request body: {e}")))?;
    if body.proposal.run_id != run {
        return Err(ApiError::new(
            ErrorCode::Validation,
            "The proposal belongs to a different run.",
        )
        .into());
    }
    let context = SubmitContext {
        sizing_id: Some(body.sizing_id),
        ranking_id: Some(body.ranking_id),
        authority_override: None,
    };
    let outcome = decisions::submit_proposal_gated(
        &state.pool,
        service.tenant,
        run,
        body.proposal,
        context,
        state.clock.as_ref(),
        state.cfg.live_trading,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(outcome)))
}

#[derive(Debug, Clone, Copy, Deserialize)]
enum ReasonCode {
    #[serde(rename = "BUDGET_EXHAUSTED")]
    BudgetExhausted,
    #[serde(rename = "HARD_OBJECTION")]
    HardObjection,
    #[serde(rename = "STALE_SNAPSHOT")]
    StaleSnapshot,
    #[serde(rename = "SCHEMA_FAILURE")]
    SchemaFailure,
    #[serde(rename = "DEADLINE")]
    Deadline,
    #[serde(rename = "NO_ELIGIBLE_SCORE")]
    NoEligibleScore,
    #[serde(rename = "PROFILE_REVOKED")]
    ProfileRevoked,
    #[serde(rename = "PROVIDER_OUTAGE")]
    ProviderOutage,
    #[serde(rename = "POLICY_REJECTED")]
    PolicyRejected,
    #[serde(rename = "TERMS_INVALID")]
    TermsInvalid,
}

impl ReasonCode {
    fn as_str(self) -> &'static str {
        match self {
            Self::BudgetExhausted => "BUDGET_EXHAUSTED",
            Self::HardObjection => "HARD_OBJECTION",
            Self::StaleSnapshot => "STALE_SNAPSHOT",
            Self::SchemaFailure => "SCHEMA_FAILURE",
            Self::Deadline => "DEADLINE",
            Self::NoEligibleScore => "NO_ELIGIBLE_SCORE",
            Self::ProfileRevoked => "PROFILE_REVOKED",
            Self::ProviderOutage => "PROVIDER_OUTAGE",
            Self::PolicyRejected => "POLICY_REJECTED",
            Self::TermsInvalid => "TERMS_INVALID",
        }
    }
}

#[derive(Default, Deserialize)]
struct Display {
    bar: Option<u32>,
    role: Option<i16>,
}

#[derive(Deserialize)]
struct AbstainRequest {
    reason_code: ReasonCode,
    message: String,
    #[serde(default)]
    display: Display,
}

/// abstainRun
async fn abstain_run(
    State(state): State<AppState>,
    service: ServicePrincipal,
    Path(run): Path<RunId>,
    ApiJson(body): ApiJson<AbstainRequest>,
) -> ApiResult<Json<Value>> {
    refuse_market(&state, &service, run, "abstain").await?;
    decisions::abstain(
        &state.pool,
        service.tenant,
        run,
        body.reason_code.as_str(),
        &body.message,
        body.display.bar.unwrap_or(ABSTAIN_BAR),
        body.display.role.unwrap_or(ABSTAIN_ROLE),
    )
    .await?;
    Ok(Json(json!({ "run_status": RunStatus::Abstained })))
}

#[cfg(test)]
mod trading_market_internal_tests {
    use crate::testkit::TestApp;
    use axum::http::{Method, StatusCode};
    use serde_json::{json, Value};
    use sqlx::PgPool;

    /// An abstained Market run on the seeded tenant (open session, fresh quote, no bars).
    async fn market_run(app: &TestApp) -> Value {
        let ids = &app.seeded.ids;
        let (tenant, connection, mandate) = (ids.tenant, ids.connections[1], ids.mandate);
        sqlx::raw_sql(&format!(
            "INSERT INTO desk.market_universe (tenant_id, connection_id, symbol)
             VALUES ('{tenant}', '{connection}', 'AAPL');
             INSERT INTO desk.market_session (tenant_id, connection_id, session_date, open_at,
               close_at, fetched_at)
             VALUES ('{tenant}', '{connection}', current_date, now() - interval '1 hour',
                     now() + interval '1 hour', now());
             INSERT INTO desk.market_observation (tenant_id, connection_id, symbol, kind,
               venue_ts, received_at, feed, bid, ask, bid_size, ask_size)
             VALUES ('{tenant}', '{connection}', 'AAPL', 'quote', now(), now(), 'iex',
                     189.30, 189.37, 2, 3);
             UPDATE desk.mandate_version SET strategy_version_ids =
               ARRAY['event-continuation@4','range-breakout@3','trend-following@5'],
               policy = jsonb_set(policy, '{{allowed_symbols}}', '[\"AAPL\"]');
             UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE broker = 'simulator';"
        ))
        .execute(&app.pool)
        .await
        .unwrap();
        let (status, run) = app
            .request(
                Method::POST,
                &format!("/v1/mandates/{mandate}/runs"),
                Some(json!({"run_source": "market", "symbol": "AAPL"})),
                &[("idempotency-key", "market-internal-0001")],
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{run}");
        run
    }

    /// FIX3-NEWS: the research worker can never stop a Market run, whatever its version: the
    /// server decided it at start.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn trading_abstain_refuses_a_market_run(pool: PgPool) {
        let app = TestApp::new(pool).await;
        let run = market_run(&app).await;
        let id = run["run_id"].as_str().unwrap();
        let (status, body) = app
            .internal_post(
                &format!("/internal/v1/runs/{id}/abstain"),
                json!({"reason_code": "PROVIDER_OUTAGE", "message": "outage"}),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body["message"].as_str().unwrap().contains("Market run"));
        let (_, after) = app
            .request(Method::GET, &format!("/v1/runs/{id}"), None, &[])
            .await;
        assert_eq!(after["reason"], run["reason"]);
    }

    /// FIX3-NEWS: the research worker can never propose on a Market run: the server builds its
    /// proposal itself. Refused before the body's terms are even read.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn trading_proposal_refuses_a_market_run(pool: PgPool) {
        let app = TestApp::new(pool).await;
        let run = market_run(&app).await;
        let id = run["run_id"].as_str().unwrap();
        let (status, body) = app
            .internal_post(
                &format!("/internal/v1/runs/{id}/proposals"),
                json!({"proposal": {}, "sizing_id": "s", "ranking_id": "r"}),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body["message"].as_str().unwrap().contains("Market run"));
        let decisions: i64 =
            sqlx::query_scalar("SELECT count(*) FROM desk.decision WHERE run_id = $1::uuid")
                .bind(id)
                .fetch_one(&app.pool)
                .await
                .unwrap();
        assert_eq!(decisions, 0);
    }
}
