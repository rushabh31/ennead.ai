//! UI2 (plan 2026-12-04 wave 3): `risk.rejected`, `entry.skipped` and `operator.command` reach
//! the Agent Room tape as the mock's existing `Gate` ("Entry blocked", Ennead_10 line 868) and
//! `Answered` ("You cancelled", line 883) rows. Pure: the projection over hand-built events.
use domain::enums::{Environment, RoleKey, RunStatus};
use domain::events::{EventEnvelope, EventType};
use domain::fixture::SessionFixture;
use domain::ids::{AccountId, EventId, RunId, TenantId};
use serde_json::{json, Value};
use storage::runs_room::{project, RoomExtras, RoomInput, RoomSession, GATEWAY, YOU};
use uuid::Uuid;

fn session() -> RoomSession {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/earnings-session/session.json");
    let fx = SessionFixture::from_json_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    RoomSession::from_fixture(&fx).unwrap()
}

fn event(
    fx: &RoomSession,
    seq: i64,
    t: EventType,
    producer: &str,
    payload: Value,
) -> EventEnvelope {
    EventEnvelope {
        schema_version: 1,
        event_id: EventId::from_uuid(Uuid::from_u128(seq as u128)),
        event_type: t,
        seq,
        tenant_id: TenantId::from_uuid(Uuid::nil()),
        account_id: AccountId::from_uuid(Uuid::nil()),
        run_id: RunId::from_uuid(Uuid::nil()),
        decision_id: None,
        environment: Environment::Paper,
        parent_event_ids: vec![],
        correlation_id: Uuid::nil(),
        causation_id: None,
        producer: producer.into(),
        occurred_at: fx.session_start + chrono::Duration::minutes(11),
        recorded_at: fx.session_start,
        strategy_version: None,
        evidence_refs: vec![],
        summary: String::new(),
        payload,
        display: None,
        tape: false,
    }
}

/// (role, kind, title, detail) of every transcript row.
fn rows(events: &[EventEnvelope], fx: &RoomSession) -> Vec<(i16, String, String, String)> {
    let extras = RoomExtras::default();
    let dto = project(&RoomInput {
        fx,
        environment: Environment::Paper,
        status: RunStatus::Abstained,
        clock_bar: 23,
        events,
        proposal: None,
        fills: &[],
        attempts: &[],
        extras: &extras,
    });
    dto.transcript
        .into_iter()
        .map(|r| (r.role, r.kind, r.title, r.detail))
        .collect()
}

#[test]
fn room_risk_rejected_is_an_entry_blocked_gate_naming_the_binding_limit() {
    let fx = session();
    let ev = event(
        &fx,
        1,
        EventType::RiskRejected,
        "account.admission",
        json!({
            "reason_code": "SIZE_ZERO",
            "message": "No whole share fits the limits.",
            "binding": "planned_loss",
            "caps": { "cash": 40, "planned_loss": 0 },
            "quantity": 0
        }),
    );
    let r = rows(&[ev], &fx);
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(r[0].0, RoleKey::PortfolioPlanner.index());
    assert_eq!(r[0].1, "Gate");
    assert_eq!(r[0].2, "Entry blocked");
    assert_eq!(
        r[0].3,
        "No whole share fits the limits. The binding limit was planned loss: 0 shares."
    );
}

#[test]
fn room_risk_rejected_without_a_sizing_shows_the_message_alone() {
    let fx = session();
    let ev = event(
        &fx,
        1,
        EventType::RiskRejected,
        "account.admission",
        json!({ "reason_code": "STALE_DATA", "message": "The quote is stale." }),
    );
    assert_eq!(rows(&[ev], &fx)[0].3, "The quote is stale.");
}

#[test]
fn room_entry_skipped_is_a_gateway_gate() {
    let fx = session();
    let ev = event(
        &fx,
        1,
        EventType::EntrySkipped,
        "account.gateway",
        json!({ "code": "SKIPPED_PRICE", "refusals": 3 }),
    );
    let r = rows(&[ev], &fx);
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!((r[0].0, r[0].1.as_str()), (GATEWAY, "Gate"));
    assert_eq!(r[0].2, "Entry skipped");
    assert_eq!(
        r[0].3,
        "The ask moved past the limit price. The entry expired unsent after 3 refused checks; no shares were bought and it is recorded as a missed opportunity."
    );
}

#[test]
fn room_operator_commands_are_your_answers() {
    let fx = session();
    let events = [
        event(
            &fx,
            1,
            EventType::OperatorCommand,
            "api",
            json!({ "action": "TakeProfitPercent", "status": "Accepted", "qty": 20 }),
        ),
        event(
            &fx,
            2,
            EventType::OperatorCommand,
            "api",
            json!({ "action": "CloseAll", "status": "AlreadyFlat", "qty": 0 }),
        ),
        event(
            &fx,
            3,
            EventType::OperatorCommand,
            "api",
            json!({ "action": "TakeProfitQty", "status": "Rejected", "qty": 0 }),
        ),
    ];
    let r = rows(&events, &fx);
    assert_eq!(r.len(), 3, "{r:?}");
    assert!(r.iter().all(|x| x.0 == YOU && x.1 == "Answered"), "{r:?}");
    assert_eq!(
        (r[0].2.as_str(), r[0].3.as_str()),
        ("You took profit", "Sell 20 shares at market.")
    );
    assert_eq!(
        (r[1].2.as_str(), r[1].3.as_str()),
        (
            "You closed the position",
            "The position was already flat. Nothing was sent."
        )
    );
    assert_eq!(
        (r[2].2.as_str(), r[2].3.as_str()),
        (
            "You took profit",
            "The command was refused. Nothing was sent."
        )
    );
}

/// decisions.rs appends `risk.rejected` then `run.abstained` in one transaction, and the abstention
/// already renders "Entry blocked": one row, carrying the binding-limit sentence.
#[test]
fn room_risk_rejected_with_an_abstention_is_one_entry_blocked_row() {
    let fx = session();
    let rejected = event(
        &fx,
        1,
        EventType::RiskRejected,
        "account.admission",
        json!({
            "reason_code": "SIZE_ZERO",
            "message": "No whole share fits the limits.",
            "binding": "planned_loss",
            "quantity": 0
        }),
    );
    let mut abstained = event(
        &fx,
        2,
        EventType::RunAbstained,
        "account.admission",
        json!({}),
    );
    abstained.tape = true;
    abstained.display = Some(domain::events::TapeDisplay {
        bar: 11,
        role: GATEWAY,
        kind: domain::enums::TapeKind::Gate,
        title: "Entry blocked".into(),
        detail: "No whole share fits the limits.".into(),
        qty: 0,
        price: rust_decimal::Decimal::ZERO,
    });
    let r = rows(&[rejected, abstained], &fx);
    let blocked: Vec<_> = r.iter().filter(|x| x.2 == "Entry blocked").collect();
    assert_eq!(blocked.len(), 1, "{r:?}");
    assert_eq!(blocked[0].0, GATEWAY);
    assert_eq!(
        blocked[0].3,
        "No whole share fits the limits. The binding limit was planned loss: 0 shares."
    );
}
