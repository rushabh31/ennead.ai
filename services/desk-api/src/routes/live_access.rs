//! Owner: BE-LIVE. Live access: the five steps, GO LIVE and revoke. Human sessions only: every
//! handler takes a `Principal` (a signed-in person's session), none is under `/internal`, and the
//! storage functions refuse an actor who is not a user of the tenant.
//!
//! The unlock reads the live Alpaca account (`GET /v2/account`, read only) with the live key files
//! `DESK_ALPACA_LIVE_KEY_ID_FILE` / `DESK_ALPACA_LIVE_SECRET_FILE`; nothing is ever submitted from
//! here. Alpaca live has never been exercised against the real service.
use crate::extract::{ApiJson, IdempotencyKey, Principal};
use crate::{ApiResult, AppState};
use axum::extract::State;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use brokers::alpaca::{
    read_live_account, read_live_account_configuration, AlpacaCredentials, AlpacaLiveConfig,
    AlpacaVenue,
};
use domain::error::{ApiError, ErrorCode};
use domain::live::{ExpiryChoice, LiveAuthority, LiveLimits, LiveRefusal, UNLOCK_PHRASE};
use domain::money::parse_decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;
use std::time::Duration;
use storage::live_access::{self, BrokerInput, BrokerReading, Idem, LiveAccessView};

/// Scope of every change to live access. Revoking also accepts `risk:pause`: it only narrows.
pub const LIVE_SCOPE: &str = "live:unlock";

/// 409 of an unlock while the Alpaca live account allows short selling (R1-11).
pub const SHORTING_MESSAGE: &str = "Turn off shorting on the Alpaca live account (Account \
     configurations: no shorting) before unlocking live trading. The desk never opens a short.";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/live-access", get(get_live_access))
        .route("/v1/live-access/broker", put(put_broker))
        .route("/v1/live-access/limits", put(put_limits))
        .route("/v1/live-access/authority", put(put_authority))
        .route("/v1/live-access/unlock", post(unlock))
        .route("/v1/live-access/revoke", post(revoke))
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Validation, message)
}

/// getLiveAccess
async fn get_live_access(
    State(state): State<AppState>,
    principal: Principal,
) -> ApiResult<Json<LiveAccessView>> {
    principal.require("connection:read")?;
    let view = live_access::get_live_access(
        &state.pool,
        principal.tenant,
        state.cfg.live_trading,
        state.clock.now(),
    )
    .await?;
    Ok(Json(view))
}

/// putLiveAccessBroker: `{broker: "Alpaca" | "Robinhood MCP", alias, ref}`.
async fn put_broker(
    State(state): State<AppState>,
    principal: Principal,
    key: IdempotencyKey,
    ApiJson(body): ApiJson<BrokerInput>,
) -> ApiResult<Json<LiveAccessView>> {
    principal.require(LIVE_SCOPE)?;
    let idem = key.0.map(|k| Idem::new(k, &body));
    let view = live_access::save_broker_idem(
        &state.pool,
        principal.tenant,
        principal.user,
        body,
        state.cfg.live_trading,
        state.clock.now(),
        idem,
    )
    .await?;
    Ok(Json(view))
}

/// Decimal strings, as everywhere else in the API.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LimitsBody {
    capital: String,
    planned_loss: String,
    stress_limit: String,
    daily_loss: String,
}

impl LimitsBody {
    fn limits(&self) -> Result<LiveLimits, ApiError> {
        let money = |name: &str, s: &str| {
            parse_decimal(s).map_err(|_| invalid(format!("{name} must be a decimal string.")))
        };
        Ok(LiveLimits {
            capital: money("capital", &self.capital)?,
            planned_loss: money("planned_loss", &self.planned_loss)?,
            stress_limit: money("stress_limit", &self.stress_limit)?,
            daily_loss: money("daily_loss", &self.daily_loss)?,
        })
    }
}

/// putLiveAccessLimits: `{capital, planned_loss, stress_limit, daily_loss}`.
async fn put_limits(
    State(state): State<AppState>,
    principal: Principal,
    key: IdempotencyKey,
    ApiJson(body): ApiJson<LimitsBody>,
) -> ApiResult<Json<LiveAccessView>> {
    principal.require(LIVE_SCOPE)?;
    let limits = body.limits()?;
    let idem = key.0.map(|k| Idem::new(k, &body));
    let view = live_access::save_limits_idem(
        &state.pool,
        principal.tenant,
        principal.user,
        limits,
        state.cfg.live_trading,
        state.clock.now(),
        idem,
    )
    .await?;
    Ok(Json(view))
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AuthorityBody {
    authority: String,
    expiry: String,
}

/// putLiveAccessAuthority: `{authority: "review" | "auto", expiry: "session" | "7d" | "30d"}`. The
/// absolute expiry is computed here from the wall clock.
async fn put_authority(
    State(state): State<AppState>,
    principal: Principal,
    key: IdempotencyKey,
    ApiJson(body): ApiJson<AuthorityBody>,
) -> ApiResult<Json<LiveAccessView>> {
    principal.require(LIVE_SCOPE)?;
    let authority: LiveAuthority = body
        .authority
        .parse()
        .map_err(|_| invalid("Choose review or auto."))?;
    let expiry: ExpiryChoice = body
        .expiry
        .parse()
        .map_err(|_| invalid("Choose session, 7d or 30d."))?;
    let idem = key.0.map(|k| Idem::new(k, &body));
    let view = live_access::save_authority_idem(
        &state.pool,
        principal.tenant,
        principal.user,
        authority,
        expiry,
        state.cfg.live_trading,
        state.clock.now(),
        idem,
    )
    .await?;
    Ok(Json(view))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UnlockBody {
    confirm: String,
}

/// The live key files: both variables must be set; nothing at a default path is used.
#[cfg(not(test))]
fn live_key_files() -> Option<(PathBuf, PathBuf)> {
    let file = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    Some((
        file("DESK_ALPACA_LIVE_KEY_ID_FILE")?,
        file("DESK_ALPACA_LIVE_SECRET_FILE")?,
    ))
}

#[cfg(test)]
thread_local! {
    /// Tests: (key files, loopback mock base url).
    pub(crate) static TEST_LIVE: std::cell::RefCell<Option<((PathBuf, PathBuf), String)>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn live_key_files() -> Option<(PathBuf, PathBuf)> {
    TEST_LIVE.with_borrow(|t| t.as_ref().map(|(files, _)| files.clone()))
}

/// The live host; in a test build a loopback mock may stand in.
fn live_config(credentials: AlpacaCredentials) -> AlpacaLiveConfig {
    let cfg = AlpacaLiveConfig::new(credentials, Default::default());
    #[cfg(test)]
    let cfg = match TEST_LIVE.with_borrow(|t| t.as_ref().map(|(_, base)| base.clone())) {
        Some(base) => AlpacaLiveConfig {
            base_url: base,
            allow_loopback_for_tests: true,
            ..cfg
        },
        None => cfg,
    };
    cfg
}

/// Reads the live broker account: its id and cash. Any failure refuses the unlock.
async fn read_broker() -> Result<BrokerReading, ApiError> {
    let unreadable = |why: &str| {
        ApiError::new(
            ErrorCode::Conflict,
            format!("The live broker account could not be read: {why}"),
        )
    };
    let read = |path: PathBuf| {
        std::fs::read_to_string(path)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    let (key_id, secret) = live_key_files()
        .and_then(|(id, secret)| Some((read(id)?, read(secret)?)))
        .ok_or_else(|| unreadable("install the Alpaca live key files."))?;
    let cfg = live_config(AlpacaCredentials::new(AlpacaVenue::Live, key_id, secret));
    let account = tokio::time::timeout(Duration::from_secs(10), read_live_account(&cfg))
        .await
        .map_err(|_| unreadable("Alpaca live did not answer in time."))?
        .map_err(|e| unreadable(&e.to_string()))?;
    if account.currency != "USD" {
        return Err(unreadable("the account is not in USD."));
    }
    // R1-6: only an active account may take live risk (not restricted, closed or onboarding).
    if account.status != "ACTIVE" {
        return Err(unreadable(&format!(
            "the account status is {}, not ACTIVE.",
            account.status
        )));
    }
    // R1-11: the desk's oversell guard counts only its own orders, so the venue itself must
    // refuse any sell that would open a short. An unreadable configuration refuses.
    let configuration = tokio::time::timeout(
        Duration::from_secs(10),
        read_live_account_configuration(&cfg),
    )
    .await
    .map_err(|_| unreadable("Alpaca live did not answer in time."))?
    .map_err(|e| unreadable(&e.to_string()))?;
    if !configuration.no_shorting {
        return Err(ApiError::new(ErrorCode::Conflict, SHORTING_MESSAGE));
    }
    Ok(BrokerReading {
        broker_account_ref: account.account_id,
        cash: account.cash,
    })
}

/// unlockLiveAccess: `{confirm: "GO LIVE"}`. 403 `LIVE_DISABLED` with the operator flag off, 422
/// for any other phrase, 409 until steps 1-4 are done or when the broker cannot be read.
async fn unlock(
    State(state): State<AppState>,
    principal: Principal,
    key: IdempotencyKey,
    ApiJson(body): ApiJson<UnlockBody>,
) -> ApiResult<Json<LiveAccessView>> {
    principal.require(LIVE_SCOPE)?;
    if body.confirm != UNLOCK_PHRASE {
        return Err(invalid("Type GO LIVE to unlock live trading.").into());
    }
    if !state.cfg.live_trading {
        return Err(live_access::refused(LiveRefusal::OperatorDisabled).into());
    }
    let idem = Idem::new(key.required()?, &json!({ "confirm": body.confirm }));
    // R-G 6: a retry under a spent key replays before any venue read, so a lost response cannot
    // turn into a 409 while live is in fact unlocked.
    if let Some(view) = live_access::replay_unlock(
        &state.pool,
        principal.tenant,
        principal.user,
        state.cfg.live_trading,
        state.clock.now(),
        idem.clone(),
    )
    .await?
    {
        return Ok(Json(view));
    }
    // Only an Alpaca live connection is read. Anything else is refused here with the gate's own
    // refusal: nothing is unlocked on a placeholder reading (R1-6).
    let chosen = live_access::chosen_connection(&state.pool, principal.tenant).await?;
    let (connection, reading) = match chosen {
        Some((id, broker, _)) if broker == "alpaca" => (id, read_broker().await?),
        Some((_, broker, _)) if broker == "robinhood_mcp" => {
            return Err(live_access::refused(LiveRefusal::RobinhoodLive).into())
        }
        Some(_) => {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                LiveRefusal::ConnectionNotAlpacaLive.message(),
            )
            .into())
        }
        None => {
            return Err(
                ApiError::new(ErrorCode::Conflict, LiveRefusal::NoConnection.message()).into(),
            )
        }
    };
    // The connection read is re-checked inside the unlock transaction, with the reading.
    let view = live_access::unlock_checked(
        &state.pool,
        principal.tenant,
        principal.user,
        &body.confirm,
        Some(connection),
        reading,
        state.cfg.live_trading,
        state.clock.now(),
        Some(idem),
    )
    .await?;
    Ok(Json(view))
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RevokeBody {
    reason: String,
}

/// revokeLiveAccess: `{reason}`. Locks at once; positions are not sold.
async fn revoke(
    State(state): State<AppState>,
    principal: Principal,
    key: IdempotencyKey,
    ApiJson(body): ApiJson<RevokeBody>,
) -> ApiResult<Json<LiveAccessView>> {
    if principal.require(LIVE_SCOPE).is_err() {
        principal.require("risk:pause")?;
    }
    let idem = key.0.map(|k| Idem::new(k, &body));
    let view = live_access::revoke_idem(
        &state.pool,
        principal.tenant,
        principal.user,
        &body.reason,
        state.cfg.live_trading,
        state.clock.now(),
        idem,
    )
    .await?;
    Ok(Json(view))
}

#[cfg(test)]
mod platform_live_access_tests {
    use crate::testkit::TestApp;
    use axum::http::{Method, StatusCode};
    use serde_json::json;
    use sqlx::PgPool;

    async fn app(pool: PgPool) -> TestApp {
        // The owner holds `live:unlock` (seed::OWNER_SCOPES), so it may change live access.
        TestApp::new(pool).await
    }

    async fn put(
        app: &TestApp,
        path: &str,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        app.request(Method::PUT, path, Some(body), &[]).await
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn live_access_is_readable_and_editable_by_a_person(pool: PgPool) {
        let app = app(pool).await;
        let (status, body) = app.get("/v1/live-access").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["operator_enabled"], false);
        assert_eq!(body["live_ready"], false);
        assert_eq!(body["steps"].as_array().unwrap().len(), 5);

        let (status, body) = put(
            &app,
            "/v1/live-access/broker",
            json!({"broker": "Alpaca", "alias": "Main", "ref": "vault:alpaca-live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["steps"][0]["done"], true);
        let (status, body) = put(
            &app,
            "/v1/live-access/limits",
            json!({"capital": "2050.00", "planned_loss": "25.00", "stress_limit": "55.00",
                   "daily_loss": "100.00"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["steps"][2]["capital"], "2050.00");
        let (status, body) = put(
            &app,
            "/v1/live-access/limits",
            json!({"capital": 2050, "planned_loss": "25", "stress_limit": "55", "daily_loss": "100"}),
        )
        .await;
        assert_eq!(status.as_u16(), 422, "money is a decimal string: {body}");
        let (status, body) = put(
            &app,
            "/v1/live-access/authority",
            json!({"authority": "review", "expiry": "7d"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["steps"][3]["expiry_choice"], "7d");
        // The operator flag is off in the test config: GO LIVE is 403 LIVE_DISABLED.
        let (status, body) = app
            .post("/v1/live-access/unlock", json!({"confirm": "GO LIVE"}), &[])
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "LIVE_DISABLED");
        let (status, _) = app
            .post("/v1/live-access/unlock", json!({"confirm": "go live"}), &[])
            .await;
        assert_eq!(status.as_u16(), 422);
        let (status, body) = app
            .post(
                "/v1/live-access/revoke",
                json!({"reason": "not today"}),
                &[],
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["unlocked"], false);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn platform_the_live_connection_is_written_by_step_one_only_and_keys_replay(
        pool: PgPool,
    ) {
        let app = app(pool).await;
        let key = [("idempotency-key", "broker-key-0001")];
        let body = json!({"broker": "Alpaca", "alias": "Main", "ref": "vault:alpaca-live"});
        let (status, first) = app
            .request(
                Method::PUT,
                "/v1/live-access/broker",
                Some(body.clone()),
                &key,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{first}");
        let (status, again) = app
            .request(Method::PUT, "/v1/live-access/broker", Some(body), &key)
            .await;
        assert_eq!((status, &again), (StatusCode::OK, &first));
        let (status, conflict) = app
            .request(
                Method::PUT,
                "/v1/live-access/broker",
                Some(json!({"broker": "Alpaca", "alias": "Other", "ref": "vault:alpaca-live"})),
                &key,
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
        assert_eq!(conflict["code"], "IDEMPOTENCY_CONFLICT");
        assert_eq!(first["revocable"], true);

        // R1-7: the generic connection draft route refuses the live connection.
        let live: uuid::Uuid = sqlx::query_scalar(
            "SELECT connection_id FROM desk.broker_connection
              WHERE environment = 'live' AND broker = 'alpaca'",
        )
        .fetch_one(&app.pool)
        .await
        .unwrap();
        let (status, err) = app
            .request(
                Method::PUT,
                &format!("/v1/connections/{live}"),
                Some(
                    json!({"environment": "Live", "alias": "x", "ref": "vault:other",
                            "endpoint": "https://api.alpaca.markets"}),
                ),
                &[],
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{err}");
        assert_eq!(
            err["message"],
            crate::routes::connections::LIVE_CONNECTION_MESSAGE
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn live_access_refuses_the_service_token_and_strangers(pool: PgPool) {
        let app = app(pool).await;
        let token = format!("Bearer {}", app.service_token);
        let tenant = app.seeded.ids.tenant.to_string();
        let service = [
            ("authorization", token.as_str()),
            ("x-desk-tenant", tenant.as_str()),
        ];
        for (method, path) in [
            (Method::GET, "/v1/live-access"),
            (Method::PUT, "/v1/live-access/broker"),
            (Method::PUT, "/v1/live-access/limits"),
            (Method::PUT, "/v1/live-access/authority"),
            (Method::POST, "/v1/live-access/unlock"),
            (Method::POST, "/v1/live-access/revoke"),
        ] {
            let body = Some(json!({}));
            let (status, _) =
                TestApp::read(app.send(method.clone(), path, body.clone(), &service).await).await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "{method} {path} with the service token"
            );
            let (status, _) = TestApp::read(app.send(method.clone(), path, body, &[]).await).await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "{method} {path} anonymous"
            );
        }
        // Nothing live-related exists under /internal.
        let (status, _) = app.internal_get("/internal/v1/live-access").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    /// A loopback stand-in for the Alpaca live host: an active USD account and the given
    /// `/v2/account/configurations` reply.
    async fn live_host(configurations: wiremock::ResponseTemplate) -> wiremock::MockServer {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v2/account"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "LIVE-ACCT-0001", "status": "ACTIVE", "currency": "USD", "cash": "5000.00"
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v2/account/configurations"))
            .respond_with(configurations)
            .mount(&server)
            .await;
        server
    }

    /// R1-11: GO LIVE is refused unless the Alpaca live account has `no_shorting` on; a false,
    /// missing or unreadable configuration refuses (fail closed).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn platform_unlock_needs_shorting_off_at_the_live_broker(pool: PgPool) {
        use wiremock::ResponseTemplate;
        let app = TestApp::with_state(pool, |state| {
            state.cfg = std::sync::Arc::new(crate::ApiConfig {
                live_trading: true,
                ..crate::testkit::test_config("test-service-token")
            });
        })
        .await;
        // Steps 1-4: the connection, a closed paper trade, limits, authority.
        let (tenant, account, mandate) = (
            app.seeded.ids.tenant,
            app.seeded.ids.paper_account,
            app.seeded.ids.mandate,
        );
        sqlx::raw_sql(&format!(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at)
             VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 'R-3001', '{account}',
               'paper', '{mandate}', 1, 'full_team', 'earnings-session', 'test', 'Closed', '[]',
               'proof-run', 'h', now());
             INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, trade_id, status, body,
               journal_watermark, usage_watermark)
             VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 1, gen_random_uuid(),
               'final', '{{\"net_contribution\":\"26.40\",\"open_quantity\":0,
                          \"reconciled_at\":\"2026-11-20T16:00:00Z\"}}', 'j', 'u');"
        ))
        .execute(&app.pool)
        .await
        .unwrap();
        for (path, body) in [
            (
                "/v1/live-access/broker",
                json!({"broker": "Alpaca", "alias": "Main", "ref": "vault:alpaca-live"}),
            ),
            (
                "/v1/live-access/limits",
                json!({"capital": "2050.00", "planned_loss": "25.00", "stress_limit": "55.00",
                       "daily_loss": "100.00"}),
            ),
            (
                "/v1/live-access/authority",
                json!({"authority": "review", "expiry": "7d"}),
            ),
        ] {
            let (status, out) = put(&app, path, body).await;
            assert_eq!(status, StatusCode::OK, "{path}: {out}");
        }
        let keys = tempfile::tempdir().unwrap();
        let (id, secret) = (keys.path().join("id"), keys.path().join("secret"));
        std::fs::write(&id, "AKLIVETEST").unwrap();
        std::fs::write(&secret, "live-secret-test").unwrap();

        let refused = [
            ResponseTemplate::new(200).set_body_json(json!({"no_shorting": false})),
            ResponseTemplate::new(200).set_body_json(json!({"dtbp_check": "entry"})),
            ResponseTemplate::new(404).set_body_json(json!({"message": "not found"})),
        ];
        for (i, reply) in refused.into_iter().enumerate() {
            let host = live_host(reply).await;
            super::TEST_LIVE.with_borrow_mut(|t| {
                *t = Some(((id.clone(), secret.clone()), host.uri()));
            });
            let key = format!("unlock-short-000{i}");
            let (status, out) = app
                .post(
                    "/v1/live-access/unlock",
                    json!({"confirm": "GO LIVE"}),
                    &[("idempotency-key", key.as_str())],
                )
                .await;
            assert_eq!(status, StatusCode::CONFLICT, "case {i}: {out}");
            if i < 2 {
                assert_eq!(out["message"], super::SHORTING_MESSAGE, "case {i}");
            }
            let (_, view) = app.get("/v1/live-access").await;
            assert_eq!(view["unlocked"], false, "case {i}");
        }
        let host =
            live_host(ResponseTemplate::new(200).set_body_json(json!({"no_shorting": true}))).await;
        super::TEST_LIVE.with_borrow_mut(|t| {
            *t = Some(((id.clone(), secret.clone()), host.uri()));
        });
        let (status, out) = app
            .post(
                "/v1/live-access/unlock",
                json!({"confirm": "GO LIVE"}),
                &[("idempotency-key", "unlock-short-0009")],
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{out}");
        assert_eq!(out["unlocked"], true);
        // R-G 6: a retry under the spent key replays before any venue read, even when the venue
        // would now refuse (shorting on) or cannot be reached.
        let host =
            live_host(ResponseTemplate::new(200).set_body_json(json!({"no_shorting": false})))
                .await;
        super::TEST_LIVE.with_borrow_mut(|t| {
            *t = Some(((id.clone(), secret.clone()), host.uri()));
        });
        let (status, again) = app
            .post(
                "/v1/live-access/unlock",
                json!({"confirm": "GO LIVE"}),
                &[("idempotency-key", "unlock-short-0009")],
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(again["unlocked"], true);
        super::TEST_LIVE.with_borrow_mut(|t| *t = None);
        let (status, again) = app
            .post(
                "/v1/live-access/unlock",
                json!({"confirm": "GO LIVE"}),
                &[("idempotency-key", "unlock-short-0009")],
            )
            .await;
        assert_eq!(status, StatusCode::OK, "no venue read at all: {again}");
    }
}
