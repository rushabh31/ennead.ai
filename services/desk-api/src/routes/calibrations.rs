//! Calibration routes (design 7.5; package E owns this file). User session only: every handler takes
//! a `Principal` (a signed-in person's session), the service token is 401, and nothing is under
//! `/internal`. A calibration is evidence from past data: approving one never unlocks live, never
//! changes limits or authority and never sends an order; every live condition still applies.
//!
//! `approve` and `revoke` carry the person's `Idempotency-Key`:
//! so the route uses `approve_idem` / `revoke_idem`, which store the response under the key.
use crate::extract::{ApiJson, IdempotencyKey, Principal};
use crate::{ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use domain::error::{ApiError, ErrorCode};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{json, Value};
use storage::calibration::{
    self as cal, ApproveCalibrationInput, CalibrationEvent, CalibrationStatus, CalibrationView,
    ListFilter,
};
use uuid::Uuid;

/// Approving widens what may go live: the same scope as the live-access steps.
pub const APPROVE_SCOPE: &str = crate::routes::live_access::LIVE_SCOPE;

/// Closed paper trades a calibration needs before approval when the operator sets nothing (the
/// powered minimum of review #6; storage refuses fewer whatever is passed).
pub const DEFAULT_PAPER_TRADES: u32 = storage::calibration_monitor::MIN_POWER_TRADES as u32;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/calibrations", get(list_calibrations))
        .route("/v1/calibrations/{calibrationId}", get(get_calibration))
        .route(
            "/v1/calibrations/{calibrationId}/approve",
            post(approve_calibration),
        )
        .route(
            "/v1/calibrations/{calibrationId}/revoke",
            post(revoke_calibration),
        )
}

/// `DESK_CALIBRATION_PAPER_TRADES` (default 40, floor 40). Anything unreadable or below 40 is the
/// default: the requirement can be raised by the operator but never lowered under 40.
pub fn paper_trades_required_from(value: Option<&str>) -> u32 {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => v
            .parse::<u32>()
            .ok()
            .filter(|n| *n >= DEFAULT_PAPER_TRADES)
            .unwrap_or(DEFAULT_PAPER_TRADES),
        None => DEFAULT_PAPER_TRADES,
    }
}

fn paper_trades_required() -> u32 {
    paper_trades_required_from(
        std::env::var("DESK_CALIBRATION_PAPER_TRADES")
            .ok()
            .as_deref(),
    )
}

/// The server-computed display score of `strategy::score_pair`, with every gate that belongs to a
/// run (spread, quote, stress) held open: the browser does no arithmetic. `None` without model
/// support.
fn score_bp(row: &cal::CalibrationRow) -> Option<Decimal> {
    if !row.model_support {
        return None;
    }
    strategy::score_pair(&strategy::PairInput {
        instrument_id: row.symbol.clone(),
        strategy_version: row.strategy_version_id.clone(),
        ev_net: row.ev_net,
        lower_bound: row.lower_bound,
        es95: row.es95,
        lambda: row.lambda,
        reserved_capital: row.reserved_capital,
        spread_bp: Decimal::ZERO,
        max_spread_bp: Decimal::ONE,
        model_support: row.model_support,
        executable_quote: true,
        capacity_ok: row.capacity_ok,
        stress_ok: true,
    })
    .score_bp
}

fn dec(v: Option<Decimal>) -> Value {
    v.map_or(Value::Null, |d| Value::String(d.to_string()))
}

fn stamp(t: DateTime<Utc>) -> Value {
    json!(t)
}

/// The OpenAPI `CalibrationCostModel` from the stored JSON (decimal strings as stored), or null when
/// a field it requires is missing. `calib@1` rows carry no `half_spread_samples`,
/// `half_spread_sessions` or `half_spread_percentile`, which are then left out.
fn cost_model(stored: &Value) -> Value {
    const REQUIRED: [&str; 5] = [
        "half_spread_bp",
        "slippage_bp",
        "stop_slippage_bp",
        "fee_per_execution",
        "half_spread_source",
    ];
    const OPTIONAL: [&str; 3] = [
        "half_spread_samples",
        "half_spread_sessions",
        "half_spread_percentile",
    ];
    if REQUIRED.iter().any(|k| stored.get(k).is_none()) {
        return Value::Null;
    }
    let out: serde_json::Map<String, Value> = REQUIRED
        .iter()
        .chain(OPTIONAL.iter())
        .filter_map(|k| stored.get(k).map(|v| ((*k).to_string(), v.clone())))
        .collect();
    Value::Object(out)
}

/// The OpenAPI `Calibration`: money and statistics as decimal strings, never numbers.
fn to_json(view: &CalibrationView, required: u32) -> Value {
    let r = &view.row;
    let event_of = |action: &str| -> Option<&CalibrationEvent> {
        view.latest_event.as_ref().filter(|e| e.action == action)
    };
    let approval = event_of("approve_live").map(|e| {
        json!({"actor_name": e.actor_name, "occurred_at": stamp(e.occurred_at), "note": e.note})
    });
    let suspension = event_of("suspend").map(|e| {
        json!({"reason_code": e.reason_code, "detail": e.detail, "occurred_at": stamp(e.occurred_at)})
    });
    let mut out = json!({
        "calibration_id": r.calibration_id,
        "label": r.label,
        "digest": r.digest,
        "symbol": r.symbol,
        "strategy_version_id": r.strategy_version_id,
        "manifest_digest": r.manifest_digest,
        "method_version": r.method_version,
        "feed": r.feed,
        "universe_size": r.universe_size,
        "seed": r.seed,
        "seed_overridden": r.seed != 42,
        "data_from": r.data_from,
        "data_to": r.data_to,
        "selection_from": r.selection_from,
        "selection_to": r.selection_to,
        "evaluation_from": r.evaluation_from,
        "evaluation_to": r.evaluation_to,
        "data_digest": r.data_digest,
        "family_size": r.family_size,
        "signals": r.signals,
        "unfilled": r.unfilled,
        "selection_trades": r.selection_trades,
        "sample_size": r.sample_size,
        "trade_sessions": r.trade_sessions,
        "cost_model": cost_model(&r.cost_model),
    });
    let stats = json!({
        "ev_net": dec(r.ev_net),
        "lower_bound": dec(r.lower_bound),
        "es95": dec(r.es95),
        "stdev": dec(r.stdev),
        "stress_ratio": dec(r.stress_ratio),
        "score_bp": dec(score_bp(r)),
        "lambda": r.lambda.to_string(),
        "reserved_capital": r.reserved_capital.to_string(),
        "model_support": r.model_support,
        "support_reasons": r.support_reasons,
        "capacity_ok": r.capacity_ok,
        "status": view.status,
        "valid_until": stamp(r.valid_until),
        "created_at": stamp(r.created_at),
        "approval": approval,
        "suspension": suspension,
        "paper_trades": view.paper_trades,
        "live_trades": view.live_trades,
        "paper_trades_required": required,
        "approve_phrase": format!("{}{}", cal::APPROVE_PREFIX, r.label),
    });
    if let (Some(a), Value::Object(b)) = (out.as_object_mut(), stats) {
        a.extend(b);
    }
    out
}

fn validation(message: &str) -> crate::ApiErrorResponse {
    ApiError::new(ErrorCode::Validation, message).into()
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    symbol: Option<String>,
    strategy_version_id: Option<String>,
    status: Option<CalibrationStatus>,
}

/// listCalibrations: newest first.
async fn list_calibrations(
    State(state): State<AppState>,
    principal: Principal,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Value>> {
    principal.require("research:read")?;
    let mut views = cal::list(
        &state.pool,
        principal.tenant,
        ListFilter {
            symbol: q.symbol,
            strategy_version_id: q.strategy_version_id,
            status: q.status,
        },
        state.clock.now(),
    )
    .await?;
    views.sort_by(|a, b| {
        (b.row.created_at, b.row.calibration_id).cmp(&(a.row.created_at, a.row.calibration_id))
    });
    let required = paper_trades_required();
    let items: Vec<Value> = views.iter().map(|v| to_json(v, required)).collect();
    Ok(Json(json!({ "items": items })))
}

/// getCalibration: 404 for an unknown id or another workspace's.
async fn get_calibration(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    principal.require("research:read")?;
    let view = cal::get(&state.pool, principal.tenant, id, state.clock.now()).await?;
    Ok(Json(to_json(&view, paper_trades_required())))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApproveBody {
    confirm: String,
    /// Required: the digest the person reviewed.
    digest: String,
    #[serde(default)]
    note: Option<String>,
}

/// approveCalibration: `{confirm: "APPROVE CALIBRATION <label>", digest, note?}`.
async fn approve_calibration(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<Uuid>,
    key: IdempotencyKey,
    ApiJson(body): ApiJson<ApproveBody>,
) -> ApiResult<Json<Value>> {
    principal.require(APPROVE_SCOPE)?;
    let key = key.required()?;
    let now = state.clock.now();
    // 404 first, then the phrase: the label is the calibration's.
    let current = cal::get(&state.pool, principal.tenant, id, now).await?;
    let phrase = format!("{}{}", cal::APPROVE_PREFIX, current.row.label);
    if body.confirm != phrase {
        return Err(validation(&format!("Type {phrase} to approve.")));
    }
    if body.digest.trim().is_empty() {
        return Err(validation("Give the digest you reviewed."));
    }
    let view = cal::approve_idem(
        &state.pool,
        principal.tenant,
        principal.user,
        id,
        ApproveCalibrationInput {
            confirm: body.confirm,
            digest: body.digest,
            note: body.note,
        },
        paper_trades_required(),
        Some(key),
        now,
    )
    .await?;
    Ok(Json(to_json(&view, paper_trades_required())))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RevokeBody {
    #[serde(default)]
    note: Option<String>,
}

/// revokeCalibration: no phrase (stopping is always easy); `risk:pause` suffices too.
async fn revoke_calibration(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<Uuid>,
    key: IdempotencyKey,
    ApiJson(body): ApiJson<RevokeBody>,
) -> ApiResult<Json<Value>> {
    if principal.require(APPROVE_SCOPE).is_err() {
        principal.require("risk:pause")?;
    }
    let key = key.required()?;
    let now = state.clock.now();
    let view = cal::revoke_idem(
        &state.pool,
        principal.tenant,
        principal.user,
        id,
        body.note,
        Some(key),
        now,
    )
    .await?;
    Ok(Json(to_json(&view, paper_trades_required())))
}

#[cfg(test)]
mod platform_calibration_tests {
    use super::paper_trades_required_from;
    use crate::testkit::TestApp;
    use axum::http::{Method, StatusCode};
    use serde_json::{json, Value};
    use sqlx::PgPool;
    use uuid::Uuid;

    #[test]
    fn platform_paper_trades_required_defaults_and_never_drops_below_forty() {
        assert_eq!(paper_trades_required_from(None), 40);
        assert_eq!(paper_trades_required_from(Some("")), 40);
        assert_eq!(paper_trades_required_from(Some("55")), 55);
        assert_eq!(paper_trades_required_from(Some("40")), 40);
        assert_eq!(paper_trades_required_from(Some("41")), 41);
        assert_eq!(paper_trades_required_from(Some("39")), 40);
        assert_eq!(paper_trades_required_from(Some("10")), 40);
        assert_eq!(paper_trades_required_from(Some("0")), 40);
        assert_eq!(paper_trades_required_from(Some("-3")), 40);
        assert_eq!(paper_trades_required_from(Some("many")), 40);
    }

    #[test]
    fn platform_calibration_cost_model_keeps_contract_fields_only() {
        assert_eq!(super::cost_model(&json!({})), Value::Null);
        let calib1 = json!({"half_spread_bp": "3", "slippage_bp": "2", "stop_slippage_bp": "5",
                            "fee_per_execution": "0.10", "half_spread_source": "floor"});
        assert_eq!(super::cost_model(&calib1), calib1);
        let mut calib2 = calib1.clone();
        calib2["half_spread_source"] = json!("history_iex");
        calib2["half_spread_samples"] = json!(64);
        calib2["half_spread_sessions"] = json!(13);
        calib2["half_spread_percentile"] = json!("75");
        let mut extra = calib2.clone();
        extra["unknown"] = json!(1);
        assert_eq!(super::cost_model(&extra), calib2);
    }

    const DIGEST_A: &str =
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    /// Inserts a supported calibration row directly (the job is the only real writer); returns
    /// its id and label.
    async fn seed(
        app: &TestApp,
        hex8: &str,
        created_offset_days: i32,
        supported: bool,
    ) -> (Uuid, String) {
        let digest = format!("sha256:{hex8}{}", "0".repeat(56));
        let version: String = sqlx::query_scalar(
            // An intraday version: these rows carry `calib@2` (an overnight one reads `calib-d@1`).
            "SELECT strategy_version_id FROM desk.strategy_version
              WHERE manifest#>'{session_rules,hold_overnight}' IS NULL
              ORDER BY strategy_version_id LIMIT 1",
        )
        .fetch_one(&app.pool)
        .await
        .unwrap();
        let mf: String = sqlx::query_scalar(
            "SELECT content_digest FROM desk.strategy_version WHERE strategy_version_id = $1",
        )
        .bind(&version)
        .fetch_one(&app.pool)
        .await
        .unwrap();
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO desk.calibration
               (tenant_id, calibration_id, digest, label, connection_id, symbol, strategy_version_id,
                manifest_digest, method_version, params, cost_model, seed, feed, universe_size,
                data_from, data_to, selection_from, selection_to, evaluation_from, evaluation_to,
                data_digest, family_size, signals, unfilled, selection_trades, sample_size,
                trade_sessions, ev_net, lower_bound, es95, stdev, stress_ratio, model_support,
                support_reasons, capacity_ok, lambda, reserved_capital, valid_until, created_at)
             VALUES ($1, $2, $3, $4, $5, 'AAPL', $6, $7, 'calib@2', '{}', '{}', 42, 'iex', 1,
                '2026-01-02', '2026-11-27', '2026-01-02', '2026-07-31', '2026-08-03', '2026-11-27',
                $8, 1, 80, 5, 40, 60, 24,
                CASE WHEN $9 THEN 4.50 END, CASE WHEN $9 THEN 1.20 END, CASE WHEN $9 THEN 6.00 END,
                CASE WHEN $9 THEN 9.00 END, CASE WHEN $9 THEN 3.00 END, $9,
                CASE WHEN $9 THEN '{}'::text[] ELSE '{too_few_trades}'::text[] END,
                true, 0.50, 2050.00, now() + interval '30 days', now() + make_interval(days => $10))",
        )
        .bind(app.seeded.ids.tenant.as_uuid())
        .bind(id)
        .bind(&digest)
        .bind(format!("cal-{hex8}"))
        .bind(app.seeded.ids.connections[0].as_uuid())
        .bind(&version)
        .bind(mf)
        .bind(DIGEST_A)
        .bind(supported)
        .bind(created_offset_days)
        .execute(&app.pool)
        .await
        .unwrap();
        (id, format!("cal-{hex8}"))
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn platform_calibrations_list_and_get_show_strings_and_a_server_score(pool: PgPool) {
        let app = TestApp::new(pool).await;
        let (old, _) = seed(&app, "00000001", -2, true).await;
        let (new, label) = seed(&app, "00000002", -1, true).await;
        let (status, list) = app.get("/v1/calibrations").await;
        assert_eq!(status, StatusCode::OK, "{list}");
        let ids: Vec<&str> = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["calibration_id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, [new.to_string(), old.to_string()], "newest first");
        let (status, one) = app.get(&format!("/v1/calibrations/{new}")).await;
        assert_eq!(status, StatusCode::OK, "{one}");
        assert_eq!(one["label"], label);
        assert_eq!(
            one["approve_phrase"],
            format!("APPROVE CALIBRATION {label}")
        );
        assert!(one["paper_trades_required"].as_u64().unwrap() >= 1);
        assert_eq!(one["seed_overridden"], false);
        for field in [
            "ev_net",
            "lower_bound",
            "es95",
            "stdev",
            "stress_ratio",
            "score_bp",
            "lambda",
            "reserved_capital",
        ] {
            assert!(one[field].is_string(), "{field} is a decimal string: {one}");
        }
        // (1.20 - 0.50 * 6.00) * 10000 / 2050.00, half-even to 2 dp.
        assert_eq!(one["score_bp"], "-8.78");
        assert_eq!(one["approval"], Value::Null);
        assert_eq!(one["suspension"], Value::Null);
        // Filters.
        let (_, only) = app.get("/v1/calibrations?symbol=MSFT").await;
        assert_eq!(only["items"].as_array().unwrap().len(), 0);
        let (_, only) = app.get("/v1/calibrations?status=draft&symbol=AAPL").await;
        assert_eq!(only["items"].as_array().unwrap().len(), 2);
        let (status, _) = app
            .get(&format!("/v1/calibrations/{}", Uuid::new_v4()))
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn platform_calibration_without_model_support_has_no_score(pool: PgPool) {
        let app = TestApp::new(pool).await;
        let (id, _) = seed(&app, "00000003", 0, false).await;
        let (status, one) = app.get(&format!("/v1/calibrations/{id}")).await;
        assert_eq!(status, StatusCode::OK, "{one}");
        assert_eq!(one["score_bp"], Value::Null);
        assert_eq!(one["ev_net"], Value::Null);
        assert_eq!(one["status"], "unsupported");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn platform_calibration_approve_preconditions(pool: PgPool) {
        let app = TestApp::new(pool).await;
        let (id, label) = seed(&app, "00000004", 0, true).await;
        let path = format!("/v1/calibrations/{id}/approve");
        let digest: String =
            sqlx::query_scalar("SELECT digest FROM desk.calibration WHERE calibration_id = $1")
                .bind(id)
                .fetch_one(&app.pool)
                .await
                .unwrap();
        let phrase = format!("APPROVE CALIBRATION {label}");
        let body = json!({"confirm": phrase, "digest": digest});
        // The key is required.
        let (status, out) = app.post(&path, body.clone(), &[]).await;
        assert_eq!(status.as_u16(), 422, "{out}");
        // A wrong phrase, and a missing digest, are 422.
        for wrong in [
            json!({"confirm": "approve calibration", "digest": digest}),
            json!({"confirm": format!("{phrase} "), "digest": digest}),
            json!({"confirm": "GO LIVE", "digest": digest}),
            json!({"confirm": phrase}),
        ] {
            let (status, out) = app
                .post(
                    &path,
                    wrong.clone(),
                    &[("idempotency-key", "calib-approve-0001")],
                )
                .await;
            assert_eq!(status.as_u16(), 422, "{wrong}: {out}");
            assert_eq!(out["code"], "VALIDATION");
        }
        // Unknown id is 404.
        let (status, _) = app
            .post(
                &format!("/v1/calibrations/{}/approve", Uuid::new_v4()),
                body.clone(),
                &[("idempotency-key", "calib-approve-0002")],
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // A stale digest is 409, and a draft with no paper record is 409.
        for (digest, key) in [
            ("sha256:stale", "calib-approve-0003"),
            (digest.as_str(), "calib-approve-0004"),
        ] {
            let (status, out) = app
                .post(
                    &path,
                    json!({"confirm": phrase, "digest": digest}),
                    &[("idempotency-key", key)],
                )
                .await;
            assert_eq!(status, StatusCode::CONFLICT, "{digest}: {out}");
            assert_eq!(out["code"], "CONFLICT");
            let want = if digest == "sha256:stale" {
                "digest_mismatch"
            } else {
                "paper_record"
            };
            assert_eq!(out["current"]["reason"], want, "{out}");
        }
        let events: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.calibration_event")
            .fetch_one(&app.pool)
            .await
            .unwrap();
        assert_eq!(events, 0, "a refused approval writes nothing");
        // Once revoked it is not a draft: 409 even with the right phrase and digest.
        let (status, out) = app
            .post(
                &format!("/v1/calibrations/{id}/revoke"),
                json!({"note": "no"}),
                &[("idempotency-key", "calib-revoke-0001")],
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{out}");
        assert_eq!(out["status"], "revoked");
        let (status, out) = app
            .post(&path, body, &[("idempotency-key", "calib-approve-0005")])
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{out}");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn platform_calibration_revoke_is_idempotent_and_replays_the_stored_body(pool: PgPool) {
        let app = TestApp::new(pool).await;
        let (id, _) = seed(&app, "00000005", 0, true).await;
        let path = format!("/v1/calibrations/{id}/revoke");
        let (status, out) = app.post(&path, json!({}), &[]).await;
        assert_eq!(status.as_u16(), 422, "key required: {out}");
        let (status, first) = app
            .post(
                &path,
                json!({"note": "pulled"}),
                &[("idempotency-key", "calib-revoke-0002")],
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{first}");
        assert_eq!(first["status"], "revoked");
        let (status, again) = app
            .post(
                &path,
                json!({"note": "pulled"}),
                &[("idempotency-key", "calib-revoke-0002")],
            )
            .await;
        assert_eq!((status, &again), (StatusCode::OK, &first));
        let (status, out) = app
            .post(
                &path,
                json!({"note": "other"}),
                &[("idempotency-key", "calib-revoke-0002")],
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{out}");
        assert_eq!(out["code"], "IDEMPOTENCY_CONFLICT");
        // A new key on an already revoked calibration records nothing new.
        let (status, out) = app
            .post(
                &path,
                json!({}),
                &[("idempotency-key", "calib-revoke-0003")],
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{out}");
        let revokes: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM desk.calibration_event WHERE action = 'revoke'",
        )
        .fetch_one(&app.pool)
        .await
        .unwrap();
        assert_eq!(revokes, 1);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn platform_calibrations_refuse_the_service_token_strangers_and_missing_scopes(
        pool: PgPool,
    ) {
        let app = TestApp::new(pool).await;
        let (id, label) = seed(&app, "00000006", 0, true).await;
        let approve = format!("/v1/calibrations/{id}/approve");
        let revoke = format!("/v1/calibrations/{id}/revoke");
        let get = format!("/v1/calibrations/{id}");
        let phrase = format!("APPROVE CALIBRATION {label}");
        let token = format!("Bearer {}", app.service_token);
        let tenant = app.seeded.ids.tenant.to_string();
        let service = [
            ("authorization", token.as_str()),
            ("x-desk-tenant", tenant.as_str()),
            ("idempotency-key", "calib-route-0001"),
        ];
        for (method, path, body) in [
            (Method::GET, "/v1/calibrations".to_owned(), None),
            (Method::GET, get.clone(), None),
            (
                Method::POST,
                approve.clone(),
                Some(json!({"confirm": phrase, "digest": DIGEST_A})),
            ),
            (Method::POST, revoke.clone(), Some(json!({}))),
        ] {
            let (status, _) = TestApp::read(
                app.send(method.clone(), &path, body.clone(), &service)
                    .await,
            )
            .await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "{method} {path} with the service token"
            );
            let (status, _) = TestApp::read(
                app.send(
                    method.clone(),
                    &path,
                    body,
                    &[("idempotency-key", "calib-route-0002")],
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
        // Nothing calibration-related exists under /internal.
        for path in [
            "/internal/v1/calibrations",
            &format!("/internal/v1/calibrations/{id}/approve"),
        ] {
            let (status, _) = app.internal_post(path, json!({})).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        }
        // A session with research:read only reads but can neither approve nor revoke.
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
        let headers = [
            ("authorization", auth.as_str()),
            ("idempotency-key", "calib-route-0003"),
        ];
        let (status, _) = app.request(Method::GET, &get, None, &headers).await;
        assert_eq!(status, StatusCode::OK);
        let (status, out) = app
            .post(
                &approve,
                json!({"confirm": phrase, "digest": DIGEST_A}),
                &headers,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{out}");
        let (status, out) = app.post(&revoke, json!({}), &headers).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{out}");
        // risk:pause alone may revoke (stopping is always easy) but not approve.
        let pauser = storage::seed::issue_session(
            &app.pool,
            app.seeded.ids.tenant,
            app.seeded.ids.user,
            &["research:read", "risk:pause"],
            1,
        )
        .await
        .unwrap();
        let auth = format!("Bearer {pauser}");
        let headers = [
            ("authorization", auth.as_str()),
            ("idempotency-key", "calib-route-0004"),
        ];
        let (status, out) = app
            .post(
                &approve,
                json!({"confirm": phrase, "digest": DIGEST_A}),
                &headers,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{out}");
        let (status, out) = app.post(&revoke, json!({}), &headers).await;
        assert_eq!(status, StatusCode::OK, "{out}");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn platform_production_scoring_default_is_the_stored_source(pool: PgPool) {
        let app = TestApp::new(pool).await;
        let state = crate::AppState::new(app.api_pool.clone(), crate::testkit::test_config("t"));
        assert!(
            state.scoring.defers_to_stored(),
            "AppState::new must default to StoredOrNone"
        );
    }
}
