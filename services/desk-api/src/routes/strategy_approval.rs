//! Owner: FIX-APPROVE. A person approves a strategy version for this workspace's live entries, or
//! withdraws that approval (0018). Human sessions only: every handler takes a `Principal` (a
//! signed-in person's session; the service token is refused 401), none is under `/internal`, and
//! the storage functions refuse an actor who is not a user of the tenant.
//!
//! Approval alone never unlocks live and never sends an order: the live gate and T1 still require
//! the operator flag, the five live-access steps and GO LIVE, unexpired authority and the Alpaca
//! live connection. A changed manifest digest voids an approval.
use crate::extract::{ApiJson, IdempotencyKey, Principal};
use crate::{ApiResult, AppState};
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use storage::strategy_approval::{
    self as sa, ApproveStrategyInput, StrategyApprovalList, StrategyApprovalView,
};

/// Approving widens what may go live: the same scope as the live-access steps.
pub const APPROVE_SCOPE: &str = crate::routes::live_access::LIVE_SCOPE;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/strategy-approvals", get(list_strategy_approvals))
        .route(
            "/v1/strategy-versions/{strategyVersionId}/approve",
            post(approve_strategy_version),
        )
        .route(
            "/v1/strategy-versions/{strategyVersionId}/withdraw",
            post(withdraw_strategy_version),
        )
}

/// listStrategyApprovals (`GET /v1/strategy-versions` is the research catalogue).
async fn list_strategy_approvals(
    State(state): State<AppState>,
    principal: Principal,
) -> ApiResult<Json<StrategyApprovalList>> {
    principal.require("research:read")?;
    Ok(Json(sa::list(&state.pool, principal.tenant).await?))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApproveBody {
    confirm: String,
    /// Required (V-8): the digest the person reviewed.
    content_digest: String,
    #[serde(default)]
    note: Option<String>,
}

/// approveStrategyVersion: `{confirm: "APPROVE <strategy_version_id>", content_digest, note?}`.
async fn approve_strategy_version(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<String>,
    key: IdempotencyKey,
    ApiJson(body): ApiJson<ApproveBody>,
) -> ApiResult<Json<StrategyApprovalView>> {
    principal.require(APPROVE_SCOPE)?;
    // Overnight-paper design 10, the API lock point: an overnight version is never live, so it
    // is never approved for live. Unreadable manifests count as overnight; an id with no manifest
    // on disk is left to storage (404 when unknown) and to `check_strategy` at the live gate.
    let overnight = crate::routes::mandates::overnight_manifests(&state).is_none_or(|all| {
        all.iter()
            .any(|m| m.strategy_version_id == id && m.session_rules.hold_overnight)
    });
    if overnight {
        return Err(crate::routes::mandates::overnight_refusal().into());
    }
    let key = key.required()?;
    let view = sa::approve(
        &state.pool,
        principal.tenant,
        principal.user,
        &id,
        ApproveStrategyInput {
            confirm: body.confirm,
            content_digest: body.content_digest,
            note: body.note,
        },
        Some(key),
        state.clock.now(),
    )
    .await?;
    Ok(Json(view))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WithdrawBody {
    reason: String,
}

/// withdrawStrategyVersion: `{reason}`. Withdrawing only narrows, so `risk:pause` suffices too.
async fn withdraw_strategy_version(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<String>,
    key: IdempotencyKey,
    ApiJson(body): ApiJson<WithdrawBody>,
) -> ApiResult<Json<StrategyApprovalView>> {
    if principal.require(APPROVE_SCOPE).is_err() {
        principal.require("risk:pause")?;
    }
    let key = key.required()?;
    let view = sa::withdraw(
        &state.pool,
        principal.tenant,
        principal.user,
        &id,
        &body.reason,
        Some(key),
        state.clock.now(),
    )
    .await?;
    Ok(Json(view))
}

#[cfg(test)]
mod platform_strategy_approval_tests {
    use crate::testkit::TestApp;
    use axum::http::{Method, StatusCode};
    use serde_json::json;
    use sqlx::PgPool;

    const APPROVE: &str = "/v1/strategy-versions/range-breakout@3/approve";
    const WITHDRAW: &str = "/v1/strategy-versions/range-breakout@3/withdraw";

    fn item<'a>(list: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["strategy_version_id"] == id)
            .expect("listed")
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn platform_a_person_approves_and_withdraws_a_strategy_version(pool: PgPool) {
        let app = TestApp::new(pool).await;
        let (status, list) = app.get("/v1/strategy-approvals").await;
        assert_eq!(status, StatusCode::OK, "{list}");
        let v = item(&list, "range-breakout@3");
        assert_eq!(v["live_eligible"], false);
        assert_eq!(v["approval"], serde_json::Value::Null);
        let digest = v["content_digest"].as_str().unwrap().to_owned();

        let body = json!({"confirm": "APPROVE range-breakout@3", "content_digest": digest,
                          "note": "reviewed"});
        let (status, out) = app.post(APPROVE, body.clone(), &[]).await;
        assert_eq!(status.as_u16(), 422, "Idempotency-Key required: {out}");
        for wrong in [
            "approve range-breakout@3",
            "APPROVE range-breakout@3 ",
            "GO LIVE",
        ] {
            let (status, out) = app
                .post(
                    APPROVE,
                    json!({"confirm": wrong, "content_digest": digest}),
                    &[("idempotency-key", "approve-route-0000")],
                )
                .await;
            assert_eq!(status.as_u16(), 422, "{wrong:?}: {out}");
            assert_eq!(out["code"], "VALIDATION");
        }
        // V-8: the reviewed digest is required; an approval never means "whatever is current".
        let (status, out) = app
            .post(
                APPROVE,
                json!({"confirm": "APPROVE range-breakout@3"}),
                &[("idempotency-key", "approve-route-000a")],
            )
            .await;
        assert_eq!(status.as_u16(), 422, "{out}");
        assert_eq!(out["code"], "VALIDATION");
        let (status, out) = app
            .post(
                APPROVE,
                json!({"confirm": "APPROVE range-breakout@3", "content_digest": "sha256:stale"}),
                &[("idempotency-key", "approve-route-000b")],
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{out}");
        let (status, out) = app
            .post(
                APPROVE,
                body.clone(),
                &[("idempotency-key", "approve-route-0001")],
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{out}");
        assert_eq!(out["live_eligible"], true);
        assert_eq!(out["approval"]["action"], "approve");
        assert_eq!(out["approval"]["current"], true);
        assert_eq!(out["approval"]["manifest_digest"], digest);
        assert_eq!(
            out["approval"]["actor_user_id"],
            app.seeded.ids.user.to_string()
        );
        let (status, again) = app
            .post(APPROVE, body, &[("idempotency-key", "approve-route-0001")])
            .await;
        assert_eq!((status, &again), (StatusCode::OK, &out));
        let (status, out) = app
            .post(
                "/v1/strategy-versions/missing@1/approve",
                json!({"confirm": "APPROVE missing@1", "content_digest": digest}),
                &[("idempotency-key", "approve-route-0002")],
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{out}");

        let (status, out) = app
            .post(
                WITHDRAW,
                json!({"reason": "pulled"}),
                &[("idempotency-key", "withdraw-route-0001")],
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{out}");
        assert_eq!(out["live_eligible"], false);
        assert_eq!(out["approval"]["action"], "withdraw");
        let (_, list) = app.get("/v1/strategy-approvals").await;
        assert_eq!(item(&list, "range-breakout@3")["live_eligible"], false);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn platform_strategy_approval_refuses_the_service_token_and_strangers(pool: PgPool) {
        let app = TestApp::new(pool).await;
        let token = format!("Bearer {}", app.service_token);
        let tenant = app.seeded.ids.tenant.to_string();
        let service = [
            ("authorization", token.as_str()),
            ("x-desk-tenant", tenant.as_str()),
            ("idempotency-key", "approve-route-0003"),
        ];
        for (method, path, body) in [
            (Method::GET, "/v1/strategy-approvals", None),
            (
                Method::POST,
                APPROVE,
                Some(json!({"confirm": "APPROVE range-breakout@3"})),
            ),
            (Method::POST, WITHDRAW, Some(json!({"reason": "x"}))),
        ] {
            let (status, _) =
                TestApp::read(app.send(method.clone(), path, body.clone(), &service).await).await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "{method} {path} with the service token"
            );
            let (status, _) = TestApp::read(
                app.send(
                    method.clone(),
                    path,
                    body,
                    &[("idempotency-key", "approve-route-0004")],
                )
                .await,
            )
            .await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "{method} {path} anonymous"
            );
        }
        // Nothing approval-related exists under /internal.
        let (status, _) = app
            .internal_post(
                "/internal/v1/strategy-versions/range-breakout@3/approve",
                json!({"confirm": "APPROVE range-breakout@3"}),
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // A session without live:unlock cannot approve.
        let viewer = storage::seed::issue_session(
            &app.pool,
            app.seeded.ids.tenant,
            app.seeded.ids.user,
            &["research:read"],
            1,
        )
        .await
        .unwrap();
        let auth = format!("Bearer {viewer}");
        let (status, out) = app
            .post(
                APPROVE,
                json!({"confirm": "APPROVE range-breakout@3",
                       "content_digest": "sha256:abababababababababababababababababababababababababababababababab"}),
                &[
                    ("authorization", auth.as_str()),
                    ("idempotency-key", "approve-route-0005"),
                ],
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{out}");
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.strategy_approval")
            .fetch_one(&app.pool)
            .await
            .unwrap();
        assert_eq!(rows, 0);
    }
}
