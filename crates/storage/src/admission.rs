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
use domain::ids::{AccountId, DecisionId, IntentId, RunId};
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

/// Whether a decision would hold overnight (overnight-paper design 10). Any carrier says so: the
/// run's `hold_overnight` (0039), the proposal's session time stop, or the pinned version's
/// manifest. Fails closed: a missing run or version row, or a malformed flag, counts as overnight.
pub(crate) async fn holds_overnight(
    tx: &mut Tx<'_>,
    run: RunId,
    proposal: &domain::proposal::Proposal,
) -> Result<bool, StorageError> {
    if proposal.exit_policy.time_stop_session.is_some() {
        return Ok(true);
    }
    let intraday: Option<bool> = sqlx::query_scalar(
        "SELECT NOT r.hold_overnight
                AND COALESCE(v.manifest#>'{session_rules,hold_overnight}', 'false'::jsonb)
                    = 'false'::jsonb
                AND v.manifest#>'{relative_exit,time_stop_after_entry_sessions}' IS NULL
           FROM desk.workflow_run r
           JOIN desk.strategy_version v ON v.strategy_version_id = $2
          WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1",
    )
    .bind(run.as_uuid())
    .bind(&proposal.strategy_version)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(intraday != Some(true))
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
    // Finding edge 7 (X-1): an exploration run never opens live risk, whatever the live gate
    // would say (checked first, so the refusal names the lane).
    if live && exploration::run_is_exploration(tx, head.run_id).await? {
        let gate = GateCode::ExplorationNotPaper;
        return Err(StorageError::Api(ApiError::policy(
            gate,
            gate.message(None, None),
        )));
    }
    // Overnight-paper design 10 (T1 lock point): an overnight hold never opens live risk, before
    // any other live condition or reservation is read.
    if live && holds_overnight(tx, head.run_id, &head.proposal).await? {
        let gate = GateCode::OvernightNotPaper;
        return Err(StorageError::Api(ApiError::policy(
            gate,
            gate.message(None, None),
        )));
    }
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
    // Finding edge 7 (X-1): an exploration entry is paper only and within the lane's limits,
    // read under the admission lock (T1 gate EXPLORATION_NOT_PAPER). Fails closed.
    let exploring = exploration::run_is_exploration(tx, d.run_id).await?;
    let explored = if exploring {
        let facts = exploration::facts(tx, d.mandate_id, gate.now, Some(d.run_id)).await?;
        let notional = rust_decimal::Decimal::from(d.proposal.quantity) * d.proposal.limit_price;
        let refusal = if live || d.environment != Environment::Paper {
            Some("Exploration runs only on a paper account.".to_string())
        } else {
            exploration::refusal(&facts, Some(notional))
        };
        if let Some(message) = refusal {
            return Err(StorageError::Api(ApiError::policy(
                GateCode::ExplorationNotPaper,
                message,
            )));
        }
        Some(facts)
    } else {
        None
    };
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
    if let Some(facts) = explored {
        if gateway == domain::enums::GatewayKind::AlpacaLive {
            return Err(StorageError::Api(ApiError::policy(
                GateCode::ExplorationNotPaper,
                "Exploration runs only on a paper account.".to_string(),
            )));
        }
        // The entry that reaches the limit turns the lane off (it still goes out).
        if facts.entries_total + 1 >= exploration::ENTRIES_LIMIT {
            // Switched off by the desk, not a person: no `changed_by`, and an activity row.
            let name: String = sqlx::query_scalar(
                "UPDATE desk.mandate SET exploration = false, exploration_changed_by = NULL,
                        exploration_changed_at = $2
                  WHERE tenant_id = desk.current_tenant() AND mandate_id = $1
                  RETURNING (SELECT v.name FROM desk.mandate_version v
                              WHERE v.tenant_id = mandate.tenant_id
                                AND v.mandate_id = mandate.mandate_id
                                AND v.revision = mandate.current_revision)",
            )
            .bind(d.mandate_id.as_uuid())
            .bind(gate.now)
            .fetch_one(&mut **tx)
            .await?;
            crate::activity::log(
                tx,
                p.tenant,
                "Risk",
                &format!("{name} · Exploration off: entry limit reached"),
                gate.now,
                Some(d.environment),
            )
            .await?;
        }
    }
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
    // S2: the authorised risk decision with the caps T1 sized, in the reservation's transaction.
    let risk = match &server.assessment.explained {
        Some(explained) => {
            let row = crate::risk_decision::RiskDecisionRow::of(
                d.run_id,
                Some(id),
                explained,
                None,
                &mandate.policy_digest,
                gate.now,
            )?;
            crate::risk_decision::record(tx, &row).await?;
            Some(row)
        }
        None => None,
    };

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
        (EventType::RiskReserved, "Cash reserved for the entry.", {
            let mut payload = json!({
                "intent_id": intent,
                "cash_reservation": domain::money::fmt2(d.proposal.cash_reservation),
            });
            if let (Some(r), Some(map)) = (&risk, payload.as_object_mut()) {
                if let serde_json::Value::Object(fields) = r.event_fields() {
                    map.extend(fields);
                }
            }
            payload
        }),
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
    let decision_id = input.decision_id;
    decisions::record_loss_state(pool, p.tenant, decision_id).await?;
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
    .await;
    let committed = match committed {
        // S2: a person's approval refused in T1 commits a refused risk decision; a mandate's own
        // refusal is recorded by `decisions::admit_mandate_authorized`, which also abstains.
        Err(StorageError::Api(e)) if !mandate_authority && t1_refusal(e.code) => {
            let code = e.gate.map_or(e.code.as_str(), GateCode::as_str).to_string();
            decisions::refuse_approval(
                pool,
                p.tenant,
                decision_id,
                code,
                e.message.clone(),
                gate.now,
            )
            .await?;
            return Err(StorageError::Api(e));
        }
        other => other?,
    };
    match committed {
        Committed::Disposition(d) => Ok(d),
        Committed::Expired => Err(expired()),
    }
}

/// The error codes of a T1 refusal (as opposed to a conflict, a replay or a bad request).
pub(crate) fn t1_refusal(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::PolicyRejected
            | ErrorCode::Paused
            | ErrorCode::RequoteRequired
            | ErrorCode::Expired
            | ErrorCode::LiveDisabled
    )
}

/// The paper-only exploration lane (finding edge 7, owner decision X-1). The limits live here, in
/// Rust, and T1 enforces them under the admission lock; the scan only asks them first so it does
/// not start runs T1 would refuse. Nothing here widens a gate: an exploration entry still passes
/// every other check (spread, freshness, stop, stress, mandate limits, the two expiries).
pub mod exploration {
    use crate::tx::Tx;
    use crate::StorageError;
    use chrono::{DateTime, Utc};
    use domain::enums::Environment;
    use domain::ids::{AccountId, MandateId, RunId};
    use rust_decimal::Decimal;

    /// `workflow_run.lane` of an exploration run (0037).
    pub const LANE: &str = "exploration";
    /// Notional (quantity x entry limit) of one exploration entry, at most.
    pub const NOTIONAL_CAP: Decimal = Decimal::from_parts(20_000, 0, 0, false, 2);
    /// Exploration entries per account in total; the lane turns itself off at this count.
    pub const ENTRIES_LIMIT: u32 = 20;
    /// The typed confirmation that turns the lane on.
    pub const CONFIRMATION: &str = "EXPLORE PAPER";

    /// What the limits read, at one instant.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Facts {
        pub environment: Environment,
        /// `desk.mandate.exploration`.
        pub enabled: bool,
        /// Other exploration runs of the account holding a working entry or a position.
        pub open_positions: u32,
        /// Exploration entries of the account whose run started on this New York date.
        pub entries_today: u32,
        /// Exploration entries of the account, ever.
        pub entries_total: u32,
    }

    /// Why an exploration entry may not go out, or `None`. `notional` is checked when known
    /// (T1); the scan asks without it. Pure.
    pub fn refusal(f: &Facts, notional: Option<Decimal>) -> Option<String> {
        if f.environment != Environment::Paper {
            return Some("Exploration runs only on a paper account.".into());
        }
        if !f.enabled {
            return Some("Exploration is off for this mandate.".into());
        }
        if f.entries_total >= ENTRIES_LIMIT {
            return Some(format!(
                "Exploration used its {ENTRIES_LIMIT} entries and turned itself off."
            ));
        }
        if f.open_positions >= 1 {
            return Some("An exploration position is already open.".into());
        }
        if f.entries_today >= 1 {
            return Some("Exploration already entered once today.".into());
        }
        match notional {
            Some(n) if n > NOTIONAL_CAP => Some(format!(
                "An exploration entry is at most {} notional; this one is {}.",
                domain::money::fmt2(NOTIONAL_CAP),
                domain::money::fmt2(n)
            )),
            _ => None,
        }
    }

    /// Whether `run` is in the exploration lane.
    pub async fn run_is_exploration(tx: &mut Tx<'_>, run: RunId) -> Result<bool, StorageError> {
        let lane: Option<String> = sqlx::query_scalar(
            "SELECT lane FROM desk.workflow_run
              WHERE tenant_id = desk.current_tenant() AND run_id = $1",
        )
        .bind(run.as_uuid())
        .fetch_optional(&mut **tx)
        .await?;
        Ok(lane.as_deref() == Some(LANE))
    }

    /// Whether `mandate` has the lane switched on.
    pub async fn enabled(tx: &mut Tx<'_>, mandate: MandateId) -> Result<bool, StorageError> {
        let on: Option<bool> = sqlx::query_scalar(
            "SELECT exploration FROM desk.mandate
              WHERE tenant_id = desk.current_tenant() AND mandate_id = $1",
        )
        .bind(mandate.as_uuid())
        .fetch_optional(&mut **tx)
        .await?;
        Ok(on.unwrap_or(false))
    }

    /// Exploration entries of the account: entry intents of exploration runs that are working or
    /// filled anything (an entry that died unfilled is not an entry).
    const ENTRY: &str = "EXISTS (SELECT 1 FROM desk.order_intent i
                          WHERE i.tenant_id = r.tenant_id AND i.run_id = r.run_id
                            AND i.kind = 'entry'
                            AND NOT (i.state IN ('rejected','expired','canceled')
                                     AND i.filled_qty = 0))";

    pub async fn entries_total(tx: &mut Tx<'_>, account: AccountId) -> Result<u32, StorageError> {
        let sql = format!(
            "SELECT count(*) FROM desk.workflow_run r
              WHERE r.tenant_id = desk.current_tenant() AND r.account_id = $1
                AND r.lane = 'exploration' AND {ENTRY}"
        );
        let n: i64 = sqlx::query_scalar(&sql)
            .bind(account.as_uuid())
            .fetch_one(&mut **tx)
            .await?;
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }

    /// The facts for `mandate` at `now` (wall clock), not counting `exclude_run`.
    pub async fn facts(
        tx: &mut Tx<'_>,
        mandate: MandateId,
        now: DateTime<Utc>,
        exclude_run: Option<RunId>,
    ) -> Result<Facts, StorageError> {
        let (account, environment, enabled): (uuid::Uuid, String, bool) = sqlx::query_as(
            "SELECT account_id, environment::text, exploration FROM desk.mandate
              WHERE tenant_id = desk.current_tenant() AND mandate_id = $1",
        )
        .bind(mandate.as_uuid())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(StorageError::NotFound("mandate"))?;
        let sql = format!(
            "SELECT
               count(*) FILTER (WHERE r.status IN ('Accepted','Partial fill','Open','Exiting')),
               count(*) FILTER (WHERE {ENTRY}
                 AND (r.created_at AT TIME ZONE 'America/New_York')::date
                   = ($2::timestamptz AT TIME ZONE 'America/New_York')::date)
               FROM desk.workflow_run r
              WHERE r.tenant_id = desk.current_tenant() AND r.account_id = $1
                AND r.lane = 'exploration' AND ($3::uuid IS NULL OR r.run_id <> $3)"
        );
        let (open, today): (i64, i64) = sqlx::query_as(&sql)
            .bind(account)
            .bind(now)
            .bind(exclude_run.map(|r| r.as_uuid()))
            .fetch_one(&mut **tx)
            .await?;
        let count = |n: i64| u32::try_from(n).unwrap_or(u32::MAX);
        Ok(Facts {
            environment: environment.parse()?,
            enabled,
            open_positions: count(open),
            entries_today: count(today),
            entries_total: entries_total(tx, AccountId::from_uuid(account)).await?,
        })
    }

    /// The lane of an order intent (0037 stamps it from the run), for the worker's send-time
    /// refusal. An unknown intent reads as exploration: failing closed.
    pub async fn intent_is_exploration(
        pool: &sqlx::PgPool,
        tenant: domain::ids::TenantId,
        intent: domain::ids::IntentId,
    ) -> Result<bool, StorageError> {
        let mut t = crate::tx::scoped_read(pool, tenant).await?;
        let lane: Option<String> = sqlx::query_scalar(
            "SELECT lane FROM desk.order_intent
              WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
        )
        .bind(intent.as_uuid())
        .fetch_optional(&mut *t)
        .await?;
        Ok(lane.as_deref() != Some("standard"))
    }

    /// `order_intent.hold_overnight` (0039 stamps it from the run), for the worker's send-time
    /// refusal. An unknown intent reads as overnight: failing closed. Alpaca paper overnight
    /// holds were never exercised against the real service.
    pub async fn intent_holds_overnight(
        pool: &sqlx::PgPool,
        tenant: domain::ids::TenantId,
        intent: domain::ids::IntentId,
    ) -> Result<bool, StorageError> {
        let mut t = crate::tx::scoped_read(pool, tenant).await?;
        let overnight: Option<bool> = sqlx::query_scalar(
            "SELECT hold_overnight FROM desk.order_intent
              WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
        )
        .bind(intent.as_uuid())
        .fetch_optional(&mut *t)
        .await?;
        Ok(overnight.unwrap_or(true))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn ok() -> Facts {
            Facts {
                environment: Environment::Paper,
                enabled: true,
                open_positions: 0,
                entries_today: 0,
                entries_total: 0,
            }
        }
        fn d(s: &str) -> Option<Decimal> {
            Some(domain::money::parse_decimal(s).unwrap())
        }

        #[test]
        fn limits_at_each_boundary() {
            assert_eq!(refusal(&ok(), None), None);
            assert_eq!(refusal(&ok(), d("200.00")), None);
            assert!(refusal(&ok(), d("200.01")).is_some());
            let live = Facts {
                environment: Environment::Live,
                ..ok()
            };
            assert!(refusal(&live, d("1.00")).is_some());
            let off = Facts {
                enabled: false,
                ..ok()
            };
            assert!(refusal(&off, None).is_some());
            // The 20th entry passes (19 used), the 21st does not (20 used).
            let nineteen = Facts {
                entries_total: 19,
                ..ok()
            };
            assert_eq!(refusal(&nineteen, d("200.00")), None);
            let twenty = Facts {
                entries_total: 20,
                ..ok()
            };
            assert!(refusal(&twenty, None).is_some());
            let open = Facts {
                open_positions: 1,
                ..ok()
            };
            assert!(refusal(&open, None).is_some());
            let today = Facts {
                entries_today: 1,
                ..ok()
            };
            assert!(refusal(&today, None).is_some());
        }

        #[test]
        fn the_cap_is_two_hundred() {
            assert_eq!(domain::money::fmt2(NOTIONAL_CAP), "200.00");
        }
    }
}
