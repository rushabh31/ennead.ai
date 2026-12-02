//! Owner: task B2.
//! T1: accept a proposal (design doc section 8). One SERIALIZABLE transaction: lock, verify,
//! reserve through `desk.reserve_entry`, record the approval.
use crate::decisions::{
    self, account_event, api, api_retry, invalid, live_disabled, replay, to_json,
    DecisionAuthority, DecisionRow, DecisionStatus, DispositionDto, DispositionKind, Exposure,
    PrincipalCtx, RunRow,
};
use crate::plan_options::PlanOverride;
use crate::tx::{self, Tx};
use crate::{connections, idempotency, trace, StorageError};
use chrono::{DateTime, Duration, Utc};
use domain::enums::{Environment, GateCode, RunStatus, RunVariant};
use domain::error::{ApiError, ErrorCode, RetryClass, Violation};
use domain::events::EventType;
use domain::ids::{AccountId, DecisionId, IntentId};
use domain::live::RunSource;
use domain::money::fmt2;
use futures::FutureExt;
use risk::negotiate::{IssueCode, NegotiateError};
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct ApproveInput {
    pub decision_id: DecisionId,
    pub proposal_digest: String,
    pub account_id: AccountId,
    pub environment: Environment,
    pub expires_at: DateTime<Utc>,
    pub idem_key: String,
}

/// What the transaction committed. An expiry is committed (status `expired`) and then reported.
enum Committed {
    Disposition(DispositionDto),
    Expired,
}

fn paused(message: &str) -> StorageError {
    api_retry(ErrorCode::Paused, message, RetryClass::AfterReconcile)
}

fn expired() -> StorageError {
    api_retry(
        ErrorCode::Expired,
        "The decision has expired.",
        RetryClass::AfterRequote,
    )
}

async fn intent_of(
    tx: &mut Tx<'_>,
    decision: DecisionId,
) -> Result<Option<IntentId>, StorageError> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "SELECT intent_id FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND decision_id = $1 AND kind = 'entry'",
    )
    .bind(decision.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(id.map(IntentId::from_uuid))
}

/// 409 REQUOTE_REQUIRED. `current` previews the decision a requote would create; when no preview
/// is possible (a gate now fails) it is the current decision with its gate message.
async fn requote_required(
    tx: &mut Tx<'_>,
    d: &DecisionRow,
    run: &RunRow,
    message: &str,
) -> Result<StorageError, StorageError> {
    let mut current = decisions::get_decision(tx, d.decision_id).await?;
    // A Market run is never requoted (its proposal is priced from the run's own snapshot): no
    // preview, the current decision with its message.
    let Some(fx) = run.fixture.map(|_| run.session()).transpose()? else {
        return Ok(StorageError::Api(ApiError {
            retry_class: RetryClass::AfterRequote,
            current: Some(to_json(&current)?),
            ..ApiError::new(ErrorCode::RequoteRequired, message)
        }));
    };
    let mandate = decisions::current_mandate(tx, d.mandate_id, d.run_id).await?;
    let manifest = decisions::load_manifest(tx, &d.proposal.strategy_version).await?;
    let server = decisions::recompute(tx, fx, &mandate, d.proposal.variant).await?;
    if let Ok(preview) =
        decisions::requoted_proposal(fx, &manifest, &server, &mandate, d, run.now())
    {
        current.proposal_digest = domain::digest::canonical_digest(&preview);
        current.expires_at = preview.expires_at;
        current.gate_message = None;
        current.review.cash_reservation = preview.cash_reservation;
        current.review.stop_trigger = preview.stop_trigger;
        current.review.modeled_gap_loss = preview.stress_loss;
        current.review.expected_model_cost = preview.expected_model_cost;
        current.review.headline = format!(
            "Buy {} {} · Limit {}",
            preview.quantity,
            preview.symbol,
            domain::money::usd(preview.limit_price)
        );
        current.proposal = preview;
    }
    Ok(StorageError::Api(ApiError {
        retry_class: RetryClass::AfterRequote,
        current: Some(to_json(&current)?),
        ..ApiError::new(ErrorCode::RequoteRequired, message)
    }))
}

/// Account-level refusals: pause, disabled egress, an open critical reconciliation break.
async fn account_open(tx: &mut Tx<'_>, account: AccountId) -> Result<i64, StorageError> {
    let (epoch, is_paused, egress): (i64, bool, bool) = sqlx::query_as(
        "SELECT writer_epoch, paused, egress_enabled FROM desk.account
          WHERE tenant_id = desk.current_tenant() AND account_id = $1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("account"))?;
    if is_paused {
        return Err(paused(&GateCode::AccountPaused.message(None, None)));
    }
    if !egress {
        return Err(paused(
            "Broker egress is disabled. Reconcile before new exposure.",
        ));
    }
    if critical_break(tx, account).await? {
        return Err(paused(
            "A critical reconciliation break is open. New exposure is blocked.",
        ));
    }
    Ok(epoch)
}

pub(crate) async fn critical_break(
    tx: &mut Tx<'_>,
    account: AccountId,
) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.reconciliation_break
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND status = 'open'
            AND severity = 'critical')",
    )
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?)
}

/// Maps the exceptions of `desk.reserve_entry`.
fn reservation_error(e: sqlx::Error, cash: rust_decimal::Decimal) -> StorageError {
    let message = e.as_database_error().map(|d| d.message().to_string());
    match message.as_deref() {
        Some("account admission failed" | "mandate allocation exceeded") => {
            let gate = GateCode::InsufficientCapital;
            StorageError::Api(ApiError::policy(gate, gate.message(Some(cash), None)))
        }
        Some("invalid or expired terms") => expired(),
        _ => e.into(),
    }
}

/// What T1 needs to decide a live entry: the process's operator flag (`DESK_LIVE_TRADING`) and the
/// wall-clock time of the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveGate {
    pub operator_enabled: bool,
    pub now: DateTime<Utc>,
}

impl LiveGate {
    /// Live trading off: every live approval is refused exactly as before live access existed.
    pub fn off() -> Self {
        Self {
            operator_enabled: false,
            now: Utc::now(),
        }
    }
}

/// Where the run's prices come from, as persisted at run start (`workflow_run.run_source`).
/// Anything unreadable is `Fixture`, which the live gate refuses.
fn run_source(run: &RunRow) -> RunSource {
    run.run_source
}

/// 422 VALIDATION on one `plan_override` field (A §4.3 steps 8-9). No clamping.
fn override_invalid(field: &str, message: String) -> StorageError {
    StorageError::Api(ApiError {
        violations: vec![Violation {
            field: format!("plan_override.{field}"),
            message: message.clone(),
        }],
        ..ApiError::new(ErrorCode::Validation, message)
    })
}

/// The idempotency request hash. A plan override is part of it (A §4.3 step 2: the same key with
/// a different override is IDEMPOTENCY_CONFLICT); a request without one hashes exactly as before.
fn request_hash(
    input: &ApproveInput,
    mandate_authority: bool,
    plan_override: Option<&PlanOverride>,
) -> String {
    let mut body = json!({
        "proposal_digest": input.proposal_digest, "account_id": input.account_id,
        "environment": input.environment, "expires_at": input.expires_at,
        "mandate_authority": mandate_authority,
    });
    if let (Some(o), Some(map)) = (plan_override, body.as_object_mut()) {
        map.insert("plan_override".into(), json!(o));
    }
    idempotency::request_hash(&body)
}

async fn accept_in_tx(
    tx: &mut Tx<'_>,
    p: &PrincipalCtx,
    input: &ApproveInput,
    mandate_authority: bool,
    gate: LiveGate,
    plan_override: Option<&PlanOverride>,
) -> Result<Committed, StorageError> {
    let id = input.decision_id;
    let scope = format!("POST /v1/decisions/{id}/approve");
    let hash = request_hash(input, mandate_authority, plan_override);
    if let Some(mut prior) = replay::<DispositionDto>(tx, &scope, &input.idem_key, &hash).await? {
        prior.replayed = true;
        return Ok(Committed::Disposition(prior));
    }

    let head = decisions::load_decision(tx, id, false).await?;
    let live = input.environment == Environment::Live || head.environment == Environment::Live;
    if live && !gate.operator_enabled {
        return Err(live_disabled());
    }
    decisions::lock_admission(tx, head.account_id, head.mandate_id).await?;
    let d = decisions::load_decision(tx, id, true).await?;
    let run = decisions::lock_run(tx, d.run_id).await?;
    // The live gate (conditions (a)-(d), human review, market-data run), read under the account
    // lock that unlock and revoke also take. Wall clock: the run's clock plays no part.
    if live {
        if input.environment != Environment::Live || d.environment != Environment::Live {
            return Err(live_disabled());
        }
        crate::live_access::check_entry(
            tx,
            d.account_id,
            gate.operator_enabled,
            gate.now,
            run_source(&run),
            mandate_authority,
        )
        .await?;
    }

    if input.proposal_digest != d.digest
        || input.account_id != d.account_id
        || input.environment != d.environment
        || input.expires_at != d.expires_at
    {
        return Err(StorageError::Conflict(
            "The approval does not match the decision's digest, account, environment and expiry."
                .into(),
        ));
    }
    match d.status {
        DecisionStatus::Approved | DecisionStatus::AutoAuthorized => {
            // An approval with other plan terms than the stored ones is not a replay.
            if let Some(o) = plan_override {
                let crew_t2 = d
                    .proposal
                    .exit_policy
                    .final_target
                    .as_ref()
                    .map(|f| f.trigger_close_gte);
                let asked_t2 = o.target2.or(crew_t2);
                let same = match decisions::amendment(tx, id).await? {
                    Some(a) => a.stop_trigger == o.stop_trigger && a.target2 == asked_t2,
                    None => o.stop_trigger == d.proposal.stop_trigger && asked_t2 == crew_t2,
                };
                if !same {
                    return Err(StorageError::Conflict(
                        "The decision was already approved with other plan terms.".into(),
                    ));
                }
            } else if decisions::amendment(tx, id).await?.is_some() {
                // Crew terms asked after an amended approval: other plan terms, not a replay.
                return Err(StorageError::Conflict(
                    "The decision was already approved with other plan terms.".into(),
                ));
            }
            let disposition = if d.status == DecisionStatus::Approved {
                DispositionKind::Approved
            } else {
                DispositionKind::AutoAuthorized
            };
            return Ok(Committed::Disposition(DispositionDto {
                decision_id: id,
                disposition,
                run_status: run.status,
                intent_id: intent_of(tx, id).await?,
                replayed: true,
            }));
        }
        DecisionStatus::PendingApproval => {}
        DecisionStatus::Expired => return Err(expired()),
        DecisionStatus::Superseded => {
            return Err(api_retry(
                ErrorCode::RequoteRequired,
                "The decision was superseded by a requote.",
                RetryClass::AfterRequote,
            ))
        }
        status => {
            return Err(StorageError::Conflict(format!(
                "A {status} decision cannot be approved."
            )))
        }
    }
    let required = if mandate_authority {
        DecisionAuthority::MandateAuthorized
    } else {
        DecisionAuthority::ApprovalRequired
    };
    if d.authority != required || run.status.is_terminal() {
        return Err(StorageError::Conflict(
            "This authority cannot approve the decision.".into(),
        ));
    }
    // The decision expiry is checked against the run clock: session time for a fixture run, the
    // (injected) wall clock for a Market run (plan §0.3).
    if run.now_at(Some(gate.now)) >= d.expires_at {
        sqlx::query(
            "UPDATE desk.decision SET status = 'expired', decided_at = now()
              WHERE tenant_id = desk.current_tenant() AND decision_id = $1",
        )
        .bind(id.as_uuid())
        .execute(&mut **tx)
        .await?;
        let ev = account_event(
            &run,
            Some(id),
            EventType::ApprovalExpired,
            id,
            "The decision expired before approval.",
            json!({ "decision_id": id, "expires_at": d.expires_at }),
        );
        trace::append(tx, p.tenant, ev).await?;
        return Ok(Committed::Expired);
    }
    let mandate = decisions::current_mandate_at(tx, d.mandate_id, d.run_id, Some(gate.now)).await?;
    // Ennead_8 steps 8-9 (A §4.3): a plan override only on a person's approval of an
    // approval-required decision, and only on the grid (in memory; nothing is written).
    let mut point = None;
    if let Some(o) = plan_override {
        if mandate_authority
            || d.authority != DecisionAuthority::ApprovalRequired
            || p.user.is_none()
        {
            return Err(api(
                ErrorCode::Validation,
                "A plan change needs a person's approval of an approval-required decision.",
            ));
        }
        let neg = crate::plan_options::negotiation(tx, &run, &mandate, &d).await?;
        let terms = risk::negotiate::point(&neg.input(&d.proposal), o.stop_trigger, o.target2)
            .map_err(|e| match &e {
                NegotiateError::OutOfBounds { field, .. }
                | NegotiateError::OffGrid { field, .. } => {
                    override_invalid(field.as_str(), e.to_string())
                }
                NegotiateError::NoFinalTarget => override_invalid("target2", e.to_string()),
                NegotiateError::NonPositiveLoss => override_invalid("stop_trigger", e.to_string()),
            })?;
        point = Some(terms);
    }
    if mandate.revision != d.mandate_revision {
        let message = "The mandate changed since this decision. Requote it.";
        return Err(requote_required(tx, &d, &run, message).await?);
    }
    // Step 11: the point's terms must be the ones the person saw (`terms_digest`).
    if let (Some(o), Some(terms)) = (plan_override, &point) {
        let fresh = crate::plan_options::point_dto(&d, terms.clone());
        if fresh.terms_digest != o.terms_digest {
            return Err(StorageError::Api(ApiError {
                current: Some(to_json(&fresh)?),
                ..ApiError::new(
                    ErrorCode::PreconditionFailed,
                    "The plan's terms changed since you saw them. Review the new numbers.",
                )
            }));
        }
        // Step 12: a blocking loss issue is refused here with the fixed gate message; other
        // gates are re-run below on the effective terms and keep their own codes.
        let loss: Vec<Violation> = terms
            .issues
            .iter()
            .filter(|i| {
                matches!(
                    i.code,
                    IssueCode::PlannedLossOverLimit
                        | IssueCode::DailyLossOverLimit
                        | IssueCode::StressOverLimit
                )
            })
            .map(|i| Violation {
                field: "plan_override".into(),
                message: i.text.clone(),
            })
            .collect();
        if !loss.is_empty() {
            let gate = GateCode::LossLimit;
            return Err(StorageError::Api(ApiError {
                violations: loss,
                ..ApiError::policy(gate, gate.message(None, None))
            }));
        }
    }
    // A point equal to the crew point is no override.
    let crew_t2 = d
        .proposal
        .exit_policy
        .final_target
        .as_ref()
        .map(|f| f.trigger_close_gte);
    let point = point.filter(|t| t.stop_trigger != d.proposal.stop_trigger || t.target2 != crew_t2);
    let amended = point.as_ref().map(|t| decisions::EffectiveDto {
        stop_trigger: t.stop_trigger,
        target2: t.target2,
        planned_loss: t.planned_loss,
        stress_exit_price: t.stress_exit_price,
        stress_loss: t.stress_loss,
    });
    let effective = amended
        .clone()
        .unwrap_or_else(|| decisions::EffectiveDto::of(&d.proposal, None))
        .apply(&d.proposal);
    let epoch = account_open(tx, d.account_id).await?;
    let authority = if mandate_authority {
        domain::enums::Authority::AutoPaper
    } else {
        mandate.authority
    };
    if let Some((code, message)) = decisions::gate_live(
        &mandate,
        authority,
        &Exposure::priced(&effective, d.priced_at),
        live,
    ) {
        return Err(StorageError::Api(ApiError::policy(code, message)));
    }
    let manifest = decisions::load_manifest(tx, &d.proposal.strategy_version).await?;
    // The venue of the account's connection (SC-3); only that gateway's worker sends the order.
    let gateway = connections::gateway_for_account(tx, d.account_id, d.environment).await?;
    if run.is_market() && gateway == domain::enums::GatewayKind::Simulator {
        return Err(api(
            ErrorCode::PolicyRejected,
            "A Market run's entry cannot route to the fixture simulator.",
        ));
    }
    decisions::native_protection(
        &manifest,
        &brokers::capabilities_for(gateway, d.environment),
    )?;
    let server = decisions::recompute_run(tx, &run, &mandate, run.variant).await?;
    let Some((_, sizing)) = &server.assessment.sizing else {
        return Err(server.refusal());
    };
    let unchanged = sizing.quantity == d.proposal.quantity
        && sizing.cash_reservation == d.proposal.cash_reservation;
    if !unchanged {
        let message = "The sized terms changed since this decision. Requote it.";
        return Err(requote_required(tx, &d, &run, message).await?);
    }
    // FIX-MKT2 (R3-10): a Market entry needs an executable quote now, whatever the stale-data
    // guard says: after a one-sided, zero or crossed quote there is no price to trade at (the
    // pricing would otherwise fall back to the snapshot's quote).
    if run.is_market() {
        let Some(q) =
            crate::market_data::latest_quote(tx, d.account_id, &d.proposal.instrument_id).await?
        else {
            return Err(StorageError::Api(ApiError::policy(
                GateCode::QuoteStale,
                "No executable quote for the symbol now.".to_string(),
            )));
        };
        // An IEX quote is indicative (one exchange, not the national best bid and offer): it can
        // price an entry only while it is as fresh as the mandate's quote-age limit, whatever
        // the connection's ingest ceiling allows (FIX-MKT2, R3-10).
        let age = (gate.now - q.venue_ts).num_milliseconds();
        let limit = i64::try_from(mandate.policy.max_quote_age_ms).unwrap_or(i64::MAX);
        if crate::market_data::indicative_feed(&q.feed) && age > limit {
            return Err(StorageError::Api(ApiError::policy(
                GateCode::QuoteStale,
                format!(
                    "The IEX quote is indicative and {age} ms old; an entry needs one at most \
                     {limit} ms old."
                ),
            )));
        }
    }
    // R3-3: an open Market lot without a fresh mark leaves the loss limits unevaluable.
    if run.is_market() && crate::limits::unmarked_market_lots(tx, d.mandate_id, gate.now).await? {
        return Err(StorageError::Api(ApiError::policy(
            GateCode::DailyLossLatched,
            crate::limits::UNMARKED_MESSAGE.to_string(),
        )));
    }
    // Market calibration 7.3: the calibration the run was scored from must still be usable now.
    // Revoked, suspended or expired between the decision and T1 refuses the entry (paper:
    // PolicyRejected, live: LiveDisabled). This narrows what T1 admits and widens nothing.
    if run.is_market() {
        crate::calibration::check_pinned(tx, d.run_id, d.environment, gate.now).await?;
    }
    if live {
        // R3-6: only an approved, reviewed strategy version opens live risk.
        crate::live_access::check_strategy(tx, &d.proposal.strategy_version).await?;
        // R1-3 / R4-1: the live allocation and daily ceiling are shared by every live mandate of
        // the account (wall clock).
        crate::limits::check_live_account(
            tx,
            d.account_id,
            d.proposal.cash_reservation,
            effective.planned_loss,
            gate.now,
        )
        .await?;
    }

    // Step 14 (A §4.3, ruling §6.1): the amendment, immediately before reserve_entry in the same
    // transaction. Every refusal above returns first, and `with_retry` rolls back on any error.
    let amendment = match (&amended, plan_override) {
        (Some(e), Some(o)) => {
            sqlx::query(
                "INSERT INTO desk.decision_amendment (tenant_id, decision_id, crew_stop,
                   stop_trigger, crew_target2, target2, stress_exit_price, planned_loss,
                   stress_loss, terms_digest, actor_user_id, created_at)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,now())",
            )
            .bind(p.tenant.as_uuid())
            .bind(id.as_uuid())
            .bind(d.proposal.stop_trigger)
            .bind(e.stop_trigger)
            .bind(crew_t2)
            .bind(e.target2)
            .bind(e.stress_exit_price)
            .bind(e.planned_loss)
            .bind(e.stress_loss)
            .bind(&o.terms_digest)
            .bind(p.user.map(|u| u.as_uuid()))
            .execute(&mut **tx)
            .await?;
            Some(json!({
                "crew_stop": fmt2(d.proposal.stop_trigger),
                "stop_trigger": fmt2(e.stop_trigger),
                "crew_target2": crew_t2.map(fmt2),
                "target2": e.target2.map(fmt2),
                "planned_loss": fmt2(e.planned_loss),
                "stress_exit_price": fmt2(e.stress_exit_price),
                "stress_loss": fmt2(e.stress_loss),
                "terms_digest": o.terms_digest,
            }))
        }
        _ => None,
    };

    // Intent expiry is wall clock (glossary 0.3); the decision expiry above is run-clock time.
    let wall = Utc::now();
    let intent_expiry = if run.simulated {
        wall + Duration::hours(24)
    } else {
        // V-9: only what is left of the decision's lifetime at this approval (run clock), never
        // negative; not a full lifetime counted from the approval.
        wall + (d.expires_at - gate.now).max(Duration::zero())
    };
    let intent = IntentId::new_v4();
    sqlx::query(
        "SELECT desk.reserve_entry($1,$2,$3::desk.environment,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,
                                   $14,$15,$16,$17)",
    )
    .bind(p.tenant.as_uuid())
    .bind(d.account_id.as_uuid())
    .bind(d.environment.as_str())
    .bind(epoch)
    .bind(intent.as_uuid())
    .bind(format!("desk-{}", intent.as_uuid().simple()))
    .bind(&d.digest)
    .bind(&d.proposal.strategy_digest)
    .bind(&d.proposal.instrument_id)
    .bind(d.proposal.quantity)
    .bind(d.proposal.limit_price)
    .bind(d.proposal.fee_reserve)
    .bind(intent_expiry)
    .bind(d.mandate_id.as_uuid())
    .bind(d.run_id.as_uuid())
    .bind(id.as_uuid())
    .bind(gateway.as_str())
    .execute(&mut **tx)
    .await
    .map_err(|e| reservation_error(e, d.proposal.cash_reservation))?;

    let (approval, status, disposition) = if mandate_authority {
        (
            "mandate_authorized",
            DecisionStatus::AutoAuthorized,
            DispositionKind::AutoAuthorized,
        )
    } else {
        (
            "approved",
            DecisionStatus::Approved,
            DispositionKind::Approved,
        )
    };
    let actor = p.user.filter(|_| !mandate_authority).map(|u| u.as_uuid());
    sqlx::query(
        "INSERT INTO desk.approval (tenant_id, approval_id, decision_id, account_id, environment,
           actor_user_id, proposal_digest, expires_at, disposition)
         VALUES ($1,$2,$3,$4,$5::desk.environment,$6,$7,$8,$9)",
    )
    .bind(p.tenant.as_uuid())
    .bind(Uuid::new_v4())
    .bind(id.as_uuid())
    .bind(d.account_id.as_uuid())
    .bind(d.environment.as_str())
    .bind(actor)
    .bind(&d.digest)
    .bind(d.expires_at)
    .bind(approval)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE desk.decision SET status = $2, decided_at = now(), decided_by = $3
          WHERE tenant_id = desk.current_tenant() AND decision_id = $1",
    )
    .bind(id.as_uuid())
    .bind(status.as_str())
    .bind(actor)
    .execute(&mut **tx)
    .await?;
    for (event_type, summary, payload) in [
        (EventType::ApprovalGranted, "Entry approved.", {
            let mut payload = json!({ "decision_id": id, "disposition": approval,
                                          "proposal_digest": d.digest });
            if let (Some(a), Some(map)) = (&amendment, payload.as_object_mut()) {
                map.insert("amendment".into(), a.clone());
            }
            payload
        }),
        (
            EventType::RiskReserved,
            "Cash reserved for the entry.",
            json!({
                "intent_id": intent,
                "cash_reservation": domain::money::fmt2(d.proposal.cash_reservation),
            }),
        ),
    ] {
        let ev = account_event(&run, Some(id), event_type, id, summary, payload);
        trace::append(tx, p.tenant, ev).await?;
    }

    // A person's approval leaves one Execution row (mandate authority is the desk, not a
    // person). Replays and refusals return before this point.
    if !mandate_authority {
        let name = crate::workspace::actor_name(tx, p.user).await?;
        let prefix = if d.environment == Environment::Live {
            "Live · "
        } else {
            ""
        };
        let message = format!("{prefix}{} · Proposal approved by {name}", run.display_id);
        crate::workspace::log_by(
            tx,
            p.tenant,
            "Execution",
            &message,
            Some(d.environment),
            &name,
        )
        .await?;
    }
    // Mandate authority leaves the run and its clock to the session driver.
    let mut run_status = run.status;
    if !mandate_authority {
        // A Market run's research happens at its start; the research worker is not resumed.
        if run.variant != RunVariant::Baseline && !run.is_market() {
            decisions::enqueue_resume(tx, p.tenant, run.run_id, id, "approved").await?;
        }
        if let Some(fx) = run.simulated.then(|| run.session()).transpose()? {
            run_status = RunStatus::Accepted;
            sqlx::query(
                "UPDATE desk.workflow_run SET status = 'Accepted', updated_at = now()
                  WHERE tenant_id = desk.current_tenant() AND run_id = $1",
            )
            .bind(run.run_id.as_uuid())
            .execute(&mut **tx)
            .await?;
            let resume_bar = i32::try_from(fx.decision.approval_resume_bar)
                .map_err(|e| invalid(e.to_string()))?;
            sqlx::query(
                "UPDATE desk.run_clock SET bar = GREATEST(bar, $2), awaiting = NULL,
                        pace_mode = 'stream', paused = false, updated_at = now()
                  WHERE tenant_id = desk.current_tenant() AND run_id = $1",
            )
            .bind(run.run_id.as_uuid())
            .bind(resume_bar)
            .execute(&mut **tx)
            .await?;
        }
    }
    if run.is_market() {
        // A Market run has no resume bar: it is accepted at once (by a person or by mandate
        // authority) and the wall-clock session driver takes it from here.
        run_status = RunStatus::Accepted;
        sqlx::query(
            "UPDATE desk.workflow_run SET status = 'Accepted', updated_at = now()
              WHERE tenant_id = desk.current_tenant() AND run_id = $1",
        )
        .bind(run.run_id.as_uuid())
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE desk.run_clock SET awaiting = NULL, updated_at = now()
              WHERE tenant_id = desk.current_tenant() AND run_id = $1",
        )
        .bind(run.run_id.as_uuid())
        .execute(&mut **tx)
        .await?;
    }
    let result = DispositionDto {
        decision_id: id,
        disposition,
        run_status,
        intent_id: Some(intent),
        replayed: false,
    };
    let body = to_json(&result)?;
    idempotency::store(tx, p.tenant, &scope, &input.idem_key, &hash, 200, &body).await?;
    Ok(Committed::Disposition(result))
}

/// Approves exact terms and reserves cash. Replays return the prior disposition. Live trading is
/// off here: a live decision is refused `LIVE_DISABLED` (see [`accept_gated`]).
pub async fn accept(
    pool: &PgPool,
    p: &PrincipalCtx,
    input: ApproveInput,
    mandate_authority: bool,
) -> Result<DispositionDto, StorageError> {
    accept_gated(pool, p, input, mandate_authority, LiveGate::off()).await
}

/// 422 of a human live approval sent without the reviewer's acknowledgement.
pub const LIVE_ACK_MESSAGE: &str =
    "Confirm that this order uses real money before approving a live entry.";

/// [`accept_gated`] for a person's approval that carries the review dialog's acknowledgement
/// ("this order uses real money", R1-13): a live decision is refused 422 without it, before
/// anything else is read. Paper decisions ignore it.
pub async fn accept_acknowledged(
    pool: &PgPool,
    p: &PrincipalCtx,
    input: ApproveInput,
    gate: LiveGate,
    live_acknowledged: bool,
) -> Result<DispositionDto, StorageError> {
    accept_with_plan(pool, p, input, gate, live_acknowledged, None).await
}

/// [`accept_acknowledged`] with an optional plan change (Ennead_8 A §4.3). The override is
/// re-validated in T1 (grid, terms digest, loss limits, every gate on the effective terms) and
/// stored as `desk.decision_amendment` only on the accept path; `reserve_entry` binds the original
/// proposal digest. Only a signed-in person (`p.user`) may send one.
pub async fn accept_with_plan(
    pool: &PgPool,
    p: &PrincipalCtx,
    input: ApproveInput,
    gate: LiveGate,
    live_acknowledged: bool,
    plan_override: Option<PlanOverride>,
) -> Result<DispositionDto, StorageError> {
    if input.environment == Environment::Live && !live_acknowledged {
        return Err(api(ErrorCode::Validation, LIVE_ACK_MESSAGE));
    }
    accept_inner(pool, p, input, false, gate, plan_override).await
}

/// [`accept`] with the live gate: a live decision is admitted only when the operator flag is on
/// and `storage::live_access::check_entry` passes at `gate.now`.
pub async fn accept_gated(
    pool: &PgPool,
    p: &PrincipalCtx,
    input: ApproveInput,
    mandate_authority: bool,
    gate: LiveGate,
) -> Result<DispositionDto, StorageError> {
    accept_inner(pool, p, input, mandate_authority, gate, None).await
}

async fn accept_inner(
    pool: &PgPool,
    p: &PrincipalCtx,
    input: ApproveInput,
    mandate_authority: bool,
    gate: LiveGate,
    plan_override: Option<PlanOverride>,
) -> Result<DispositionDto, StorageError> {
    if input.idem_key.len() < 8 || input.idem_key.len() > 200 {
        return Err(api(
            ErrorCode::Validation,
            "Idempotency-Key must be 8 to 200 characters.",
        ));
    }
    let (p, input, plan_override) = (*p, Arc::new(input), Arc::new(plan_override));
    decisions::record_loss_state(pool, p.tenant, input.decision_id).await?;
    let committed = tx::with_retry(pool, p.tenant, move |t| {
        let (input, plan_override) = (input.clone(), plan_override.clone());
        async move {
            accept_in_tx(
                t,
                &p,
                &input,
                mandate_authority,
                gate,
                plan_override.as_ref().as_ref(),
            )
            .await
        }
        .boxed()
    })
    .await?;
    match committed {
        Committed::Disposition(d) => Ok(d),
        Committed::Expired => Err(expired()),
    }
}
