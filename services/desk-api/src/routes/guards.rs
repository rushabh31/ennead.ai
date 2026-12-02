//! Owner: BE-GUARDS. Safety controls: the automatic guards of an account and the bulk cancel of
//! its working entry orders. "Pause all entries" is the existing account pause/resume.
use crate::extract::{ApiJson, IdempotencyKey, Principal};
use crate::{ApiResult, AppState};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use domain::error::{ApiError, ErrorCode};
use domain::ids::AccountId;
use futures::FutureExt;
use storage::guards::{self, Guards};
use storage::orders_bulk::{self, CancelWorkingDto};
use storage::{tx, StorageError};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/accounts/{accountId}/guards",
            get(get_guards).put(put_guards),
        )
        .route(
            "/v1/accounts/{accountId}/orders/cancel-working",
            post(cancel_working),
        )
}

/// getGuards
async fn get_guards(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<AccountId>,
) -> ApiResult<Json<Guards>> {
    principal.require("research:read")?;
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    Ok(Json(guards::get(&mut t, account).await?))
}

/// putGuards: a full body. 422 when a live account switches off daily loss, stale data, uncovered
/// shares or authority expiry.
async fn put_guards(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<AccountId>,
    ApiJson(input): ApiJson<Guards>,
) -> ApiResult<Json<Guards>> {
    principal.require("risk:pause")?;
    // R-G 9: switching a guard OFF weakens a safety control, so it needs the mandate scope;
    // switching one on (or leaving it) stays with `risk:pause`. The comparison with the stored
    // guards is made inside the same transaction as the save (and its retries), so a concurrent
    // change cannot slip a switch-off past the scope check.
    let may_switch_off = principal.require("mandate:activate").is_ok();
    let p = principal.ctx();
    let saved = tx::with_retry(&state.pool, p.tenant, move |t| {
        let p = p;
        async move {
            let current = guards::get(t, account).await?;
            let switches_off = (current.daily_loss && !input.daily_loss)
                || (current.stale_data && !input.stale_data)
                || (current.agent_timeout && !input.agent_timeout)
                || (current.uncovered && !input.uncovered)
                || (current.authority_expiry && !input.authority_expiry);
            if switches_off && !may_switch_off {
                return Err(StorageError::Api(ApiError::new(
                    ErrorCode::Forbidden,
                    "Missing scope mandate:activate.",
                )));
            }
            guards::save(t, &p, account, input).await
        }
        .boxed()
    })
    .await?;
    Ok(Json(saved))
}

/// cancelWorkingOrders: 202 with the orders whose cancel was requested and those skipped.
async fn cancel_working(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<AccountId>,
    key: IdempotencyKey,
) -> ApiResult<(StatusCode, Json<CancelWorkingDto>)> {
    principal.require("risk:cancel")?;
    let result =
        orders_bulk::cancel_working(&state.pool, &principal.ctx(), account, &key.required()?)
            .await?;
    Ok((StatusCode::ACCEPTED, Json(result)))
}

#[cfg(test)]
mod trading_tests {
    use crate::testkit::TestApp;
    use axum::http::{Method, StatusCode};
    use serde_json::{json, Value};
    use sqlx::PgPool;

    const ALL_ON: &str = r#"{"daily_loss":true,"stale_data":true,"agent_timeout":true,"uncovered":true,"authority_expiry":true}"#;

    fn all_on() -> Value {
        serde_json::from_str(ALL_ON).unwrap()
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn trading_guards_get_put_and_the_live_lock(pool: PgPool) {
        let app = TestApp::new(pool).await;
        let ids = &app.seeded.ids;
        let paper = format!("/v1/accounts/{}/guards", ids.paper_account);
        let live = format!("/v1/accounts/{}/guards", ids.live_account);
        assert_eq!(app.get(&paper).await, (StatusCode::OK, all_on()));

        let mut body = all_on();
        body["stale_data"] = json!(false);
        let (status, saved) = app
            .request(Method::PUT, &paper, Some(body.clone()), &[])
            .await;
        assert_eq!((status, &saved), (StatusCode::OK, &body));
        assert_eq!(app.get(&paper).await.1, body);

        let (status, err) = app.request(Method::PUT, &live, Some(body), &[]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
        assert_eq!(err["message"], storage::guards::LIVE_LOCKED_MESSAGE);
        // R4-7: the daily-loss guard is locked on in the live book too.
        let mut daily = all_on();
        daily["daily_loss"] = json!(false);
        let (status, err) = app.request(Method::PUT, &live, Some(daily), &[]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
        assert_eq!(err["message"], storage::guards::LIVE_LOCKED_MESSAGE);
        let mut allowed = all_on();
        allowed["agent_timeout"] = json!(false);
        let (status, saved) = app
            .request(Method::PUT, &live, Some(allowed.clone()), &[])
            .await;
        assert_eq!((status, saved), (StatusCode::OK, allowed));

        // A full body: a missing or unknown switch is refused.
        let (status, _) = app
            .request(Method::PUT, &paper, Some(json!({"daily_loss": false})), &[])
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let mut extra = all_on();
        extra["kill_switch"] = json!(true);
        let (status, _) = app.request(Method::PUT, &paper, Some(extra), &[]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let unknown = format!("/v1/accounts/{}/guards", uuid::Uuid::new_v4());
        assert_eq!(app.get(&unknown).await.0, StatusCode::NOT_FOUND);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn trading_cancel_working_needs_a_key_and_replays(pool: PgPool) {
        let app = TestApp::new(pool).await;
        let account = app.seeded.ids.paper_account;
        let path = format!("/v1/accounts/{account}/orders/cancel-working");
        let (status, _) = app.request(Method::POST, &path, None, &[]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let key = [("idempotency-key", "cancel-working-01")];
        let (status, out) = app.request(Method::POST, &path, None, &key).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{out}");
        assert_eq!(
            out,
            json!({"account_id": account, "canceled": [], "skipped": []})
        );
        let (status, again) = app.request(Method::POST, &path, None, &key).await;
        assert_eq!((status, again), (StatusCode::ACCEPTED, out));
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn trading_guard_routes_enforce_scopes_and_authentication(pool: PgPool) {
        let app = TestApp::new(pool).await;
        let account = app.seeded.ids.paper_account;
        let guards = format!("/v1/accounts/{account}/guards");
        let cancel = format!("/v1/accounts/{account}/orders/cancel-working");
        let none: [(&str, &str); 0] = [];
        let (status, _) = TestApp::read(app.send(Method::GET, &guards, None, &none).await).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // A session without the risk scopes may read but not change.
        let token = storage::seed::issue_session(
            &app.pool,
            app.seeded.ids.tenant,
            app.seeded.ids.user,
            &["research:read"],
            1,
        )
        .await
        .unwrap();
        let auth = format!("Bearer {token}");
        let headers = [
            ("authorization", auth.as_str()),
            ("idempotency-key", "cancel-working-02"),
        ];
        assert_eq!(
            app.request(Method::GET, &guards, None, &headers).await.0,
            StatusCode::OK
        );
        assert_eq!(
            app.request(Method::PUT, &guards, Some(all_on()), &headers)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            app.request(Method::POST, &cancel, None, &headers).await.0,
            StatusCode::FORBIDDEN
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn trading_guards_switching_off_needs_mandate_activate(pool: PgPool) {
        let app = TestApp::new(pool).await;
        let account = app.seeded.ids.paper_account;
        let path = format!("/v1/accounts/{account}/guards");
        let token = storage::seed::issue_session(
            &app.pool,
            app.seeded.ids.tenant,
            app.seeded.ids.user,
            &["research:read", "risk:pause"],
            1,
        )
        .await
        .unwrap();
        let auth = format!("Bearer {token}");
        let headers = [("authorization", auth.as_str())];
        let mut off = all_on();
        off["stale_data"] = json!(false);
        let (status, _) = app
            .request(Method::PUT, &path, Some(off.clone()), &headers)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(app.get(&path).await.1, all_on());
        // A full-scope caller switches it off; the narrow one may switch it back on.
        assert_eq!(
            app.request(Method::PUT, &path, Some(off.clone()), &[])
                .await
                .0,
            StatusCode::OK
        );
        // Re-saving the same (already off) body is not a switch-off.
        assert_eq!(
            app.request(Method::PUT, &path, Some(off), &headers).await.0,
            StatusCode::OK
        );
        let (status, saved) = app
            .request(Method::PUT, &path, Some(all_on()), &headers)
            .await;
        assert_eq!((status, saved), (StatusCode::OK, all_on()));
    }
}
