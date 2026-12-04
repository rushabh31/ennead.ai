//! Owner: BE-ROOM (B5). The Agent Room projection of a run: crew states, lanes, phases, votes,
//! dissents, the trade plan, the quote, market P&L and the per-bar series a replay scrubs through.
//! Everything is computed here from the visible trace, the proposal, the booked fills and the
//! fixture, never by the UI. [`project`] is pure: time comes in as the run clock's bar.
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::enums::{Environment, RoleKey, RunStatus};
use domain::events::{EventEnvelope, EventType};
use domain::fixture::{BarRow, SessionFixture};
use domain::ids::RunId;
use domain::money::{fmt2, usd};
use domain::proposal::Proposal;
use domain::time::bar_label_et;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use uuid::Uuid;

/// Role index of the person using the desk in lanes and the transcript.
pub const YOU: i16 = -2;
/// Role index of the broker or paper gateway.
pub const GATEWAY: i16 = -1;

/// One booked execution of the run. `qty` is signed: buys positive, sells negative.
#[derive(Debug, Clone, PartialEq)]
pub struct RoomFill {
    pub bar: u32,
    pub qty: i64,
    pub price: Decimal,
    pub fee: Decimal,
}

/// One final model attempt of the run and its charge.
#[derive(Debug, Clone, PartialEq)]
pub struct RoomAttempt {
    pub attempt_id: Uuid,
    pub role: String,
    pub cost: Decimal,
}

/// Everything the projection reads.
pub struct RoomInput<'a> {
    pub fx: &'a RoomSession,
    pub environment: Environment,
    pub status: RunStatus,
    /// The bar the run clock has reached (the snapshot's `clock.bar`).
    pub clock_bar: u32,
    /// Events the clock has made visible, in `seq` order.
    pub events: &'a [EventEnvelope],
    pub proposal: Option<&'a Proposal>,
    pub fills: &'a [RoomFill],
    pub attempts: &'a [RoomAttempt],
    /// Ennead_8: names and crew terms the projection prints without client joins.
    pub extras: &'a RoomExtras,
}

/// Ennead_8 read-model inputs beside the trace (A §4.5): manifest labels, instrument symbols and
/// the crew's stop and stress exit (the proposal in [`RoomInput`] carries the effective terms).
#[derive(Debug, Clone, Default)]
pub struct RoomExtras {
    /// strategy version id -> display name ("Event continuation v5").
    pub strategy_names: Vec<(String, String)>,
    /// instrument id -> symbol.
    pub symbols: Vec<(String, String)>,
    /// The crew's (unamended) stop trigger and stress exit price.
    pub crew_stop: Option<Decimal>,
    pub crew_stress_exit: Option<Decimal>,
    /// The run's mandate revision limits: (planned loss, gap stress). Printed by the automatic
    /// approval row; absent, that row names no figures.
    pub mandate_limits: Option<(Decimal, Decimal)>,
}

/// The session facts the projection reads: from a fixture session for a fixture run
/// ([`RoomSession::from_fixture`], so its output is unchanged), from ingested market data for a
/// Market run. Never carries fixture narrative into a Market run.
#[derive(Debug, Clone)]
pub struct RoomSession {
    /// One row per bar from bar 0, dense (row `k` is bar `k`).
    pub bars: Vec<BarRow>,
    pub session_start: DateTime<Utc>,
    pub bar_seconds: u32,
    pub session_label: String,
    pub primary_instrument: String,
    pub instrument_symbol: String,
    pub instrument_name: String,
    /// Planned amounts before a fill use this entry price for the primary instrument.
    pub expected_entry_price: Decimal,
    /// Per-instrument rationale copy (fixture candidate copy; empty for a Market run).
    pub candidate_copy: Vec<(String, String)>,
    /// Per-role one-line summaries by role index (fixture role trace info; empty for a Market
    /// run, whose lines come from its own events).
    pub role_lines: Vec<String>,
    /// Per-role source labels by role index.
    pub role_sources: Vec<String>,
}

impl RoomSession {
    pub fn from_fixture(fx: &SessionFixture) -> Result<Self, StorageError> {
        let instrument = fx
            .instruments
            .iter()
            .find(|i| i.instrument_id == fx.primary_instrument)
            .ok_or_else(|| {
                domain::error::DomainError::Invalid("fixture has no primary instrument".into())
            })?;
        Ok(Self {
            bars: fx.bars.rows.clone(),
            session_start: fx.session_start,
            bar_seconds: fx.bar_seconds,
            session_label: fx.session_label.clone(),
            primary_instrument: fx.primary_instrument.clone(),
            instrument_symbol: instrument.symbol.clone(),
            instrument_name: instrument.name.clone(),
            expected_entry_price: fx.sizing_inputs.expected_entry_price,
            candidate_copy: fx
                .candidate_copy_entries()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            role_lines: fx.role_trace_info.clone(),
            role_sources: fx.roles.iter().map(|r| r.source.clone()).collect(),
        })
    }

    pub fn candidate_copy_entries(&self) -> impl Iterator<Item = (&str, &str)> {
        self.candidate_copy
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// The bar at `at`, clamped to the bars there are.
    pub fn at_bar(&self, at: DateTime<Utc>) -> u32 {
        let last = self.bars.len().saturating_sub(1) as i64;
        let secs = (at - self.session_start).num_seconds();
        (secs.div_euclid(i64::from(self.bar_seconds.max(1)))).clamp(0, last) as u32
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CrewDto {
    pub role: i16,
    /// queued | idle | think | tool | wait | answer | done
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaneSegDto {
    pub start_bar: u32,
    /// Exclusive. `null` while the segment is still open (waiting for you).
    pub end_bar: Option<u32>,
    /// think | tool | wait | answer
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaneDto {
    /// -2 = You, -1 = gateway, 0..8 = roles.
    pub role: i16,
    pub name: String,
    pub segs: Vec<LaneSegDto>,
    pub done_bar: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhaseDto {
    /// Planned start of a phase that has not started (`null` before the proposal).
    pub start_bar: Option<u32>,
    /// Exclusive. `null` for the phase under way; the planned end of a phase not started
    /// (`null` before the proposal).
    pub end_bar: Option<u32>,
    /// Research | Decide | Enter | Manage | Exit | Blocked
    pub name: String,
    /// False for the planned phases the run's state still implies.
    pub started: bool,
}

/// `position_by_bar[]` entry: the shares held and their average entry at a bar.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PositionAtBarDto {
    pub shares: i64,
    /// Average price of the shares bought up to the bar, 2 dp; `null` before a buy.
    pub avg_entry_price: Option<String>,
}

/// The entry of the run's trade, kept after the position is flat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TradeEntryDto {
    pub entry_avg_price: String,
    pub entry_qty: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoteDto {
    pub role: i16,
    /// support | dissent | standby
    pub stance: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DissentDto {
    pub role: i16,
    /// Low | Medium | High (from ChallengeOutput.severity minor | material | hard)
    pub severity: String,
    pub bar: u32,
    /// "v1", "v2": the plan revision the objection is about.
    pub on_plan: String,
    pub claim: String,
    /// Short lower-case topic from the first objection's `type` ("gap_risk" -> "gap risk").
    pub topic: Option<String>,
    /// The Portfolio planner's explanation reported after the objection; `null` until then.
    pub answer: Option<String>,
    /// The challenger role output's own summary (the event's `summary`), for the vote line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanLevelDto {
    /// target1 | entry | stop | stop_raised | old_stop
    pub kind: String,
    pub price: String,
    pub qty: i64,
    /// Planned P&L at this level against the entry; `null` for the entry and a superseded stop.
    pub pnl: Option<String>,
    /// First bar the level is on the plan: the proposal's bar, or the bar of the revision that
    /// added it (`stop_raised` and `old_stop` of v2).
    #[serde(default)]
    pub from_bar: u32,
    /// Ennead_8: on `target2` only, the bar of the close that triggered the final target (`null`
    /// until then). Never emitted on any other level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_bar: Option<Option<u32>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanRevisionDto {
    pub revision: u32,
    pub bar: u32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanDto {
    pub revision: u32,
    /// The exit policy's time stop: the position is closed at this bar's close.
    pub time_limit_bar: u32,
    /// `time_limit_bar` in desk time, "10:23 ET".
    pub time_limit_label: String,
    /// Highest price first.
    pub levels: Vec<PlanLevelDto>,
    pub revisions: Vec<PlanRevisionDto>,
    pub invalidations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuoteDto {
    /// Close of the clock's bar.
    pub last: String,
    /// Against the session open (the first bar's open).
    pub change: String,
    pub change_pct: String,
}

/// One transcript row in the Room's vocabulary. `seq` and `event_id` name the trace event the row
/// is projected from; rows of role -2 come from your approve, decline, flatten and cancel events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptRowDto {
    pub seq: i64,
    pub event_id: String,
    pub bar: u32,
    pub role: i16,
    /// Observe | Decision | Plan | Dissent | Order | Buy | Sell | Asked | Answered | Review | Gate
    pub kind: String,
    pub title: String,
    pub detail: String,
    pub qty: i64,
    pub price: Decimal,
}

/// Text of the strategy card the proposal itself does not carry (it is digest-bound).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProposalExtrasDto {
    /// Why the chosen pair won: the fixture's candidate copy of the proposal's instrument.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    /// Why the runner-up lost: the fixture's candidate copy of the runner-up's instrument.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_up_note: Option<String>,
    /// Ennead_8: the selected strategy, named from its manifest label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen: Option<ChosenDto>,
    /// Ennead_8: the runner-up pair; `null` when there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_up: Option<Option<RunnerUpDto>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChosenDto {
    pub name: String,
    pub strategy_version: String,
    pub score_bp: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunnerUpDto {
    pub name: String,
    pub symbol: String,
    pub strategy_version: String,
    pub score_bp: String,
    /// Why it lost (recorded text, never computed); `null` when there is none.
    pub note: Option<String>,
}

/// OpenAPI `RoomThought` (A §4.5, §5.5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThoughtDto {
    pub seq: i64,
    pub bar: u32,
    pub role: i16,
    pub text: String,
    /// model | fixture | no_model_call | server
    pub origin: String,
    pub untrusted: bool,
}

/// OpenAPI `RoomHandoff` (A §4.5, §5.5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HandoffDto {
    pub seq: i64,
    pub bar: u32,
    pub from: i16,
    pub to: i16,
    pub label: String,
    pub detail: Option<String>,
    pub tension: bool,
    pub event_id: String,
}

/// OpenAPI `RiskNow`: the worst case of the open position on effective terms.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RiskNowDto {
    pub held_qty: i64,
    pub avg_entry_price: String,
    pub protective_stop: String,
    pub gap_offset: String,
    pub gap_price: String,
    pub loss_at_stop: String,
    pub loss_at_gap: String,
    pub trailing_exit_close: Option<String>,
    pub final_target: Option<String>,
}

/// The Room fields of `RunSnapshot`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoomDto {
    pub crew: Vec<CrewDto>,
    pub lanes: Vec<LaneDto>,
    pub phases: Vec<PhaseDto>,
    pub votes: Vec<VoteDto>,
    pub dissents: Vec<DissentDto>,
    pub plan: Option<PlanDto>,
    /// `plan` as it stood at every bar of the session; `null` before the proposal's bar and
    /// after the clock.
    pub plan_by_bar: Vec<Option<PlanDto>>,
    /// Strategy card text for the proposal; absent before it or when there is no source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal_extras: Option<ProposalExtrasDto>,
    pub quote: QuoteDto,
    /// `quote` at every bar of the session; `null` after the clock.
    pub quote_by_bar: Vec<Option<QuoteDto>>,
    /// Shares held and their average entry at every bar; `null` after the clock.
    pub position_by_bar: Vec<Option<PositionAtBarDto>>,
    /// The trade's entry (average price and bought quantity), also once flat; `null` before a buy.
    pub trade: Option<TradeEntryDto>,
    /// Mark-to-market of the run's fills after broker fees at the clock's bar; at the close it
    /// equals the receipt's `broker_cash_change`. `null` before the first fill.
    pub market_pnl: Option<String>,
    /// `market_pnl` at every bar of the session; `null` before the first fill and after the clock.
    pub pnl_by_bar: Vec<Option<String>>,
    /// Settled model spend by bar (same format as `spend.settled`); `null` after the clock.
    pub spend_by_bar: Vec<Option<String>>,
    pub transcript: Vec<TranscriptRowDto>,
    /// Ennead_8: the trace events behind the proposal, seq ascending.
    pub rationale_seqs: Vec<i64>,
    /// Ennead_8: one per research role event, after the path cuts.
    pub thoughts: Vec<ThoughtDto>,
    /// Ennead_8: who handed what to whom, after the path cuts.
    pub handoffs: Vec<HandoffDto>,
    /// Ennead_8: worst case of the open position; `null` when flat.
    pub risk_now: Option<RiskNowDto>,
}

fn terminal(status: RunStatus) -> bool {
    matches!(
        status,
        RunStatus::Closed | RunStatus::Declined | RunStatus::Abstained
    )
}

/// The bar of an event: its tape bar, else the bar its sim time falls in.
fn event_bar(fx: &RoomSession, e: &EventEnvelope) -> u32 {
    if let Some(d) = &e.display {
        return d.bar;
    }
    fx.at_bar(e.occurred_at)
}

/// The bar a sim time falls in, clamped to the session.
pub fn at_bar(fx: &SessionFixture, at: DateTime<Utc>) -> u32 {
    let last = fx.bars.rows.len().saturating_sub(1) as i64;
    let secs = (at - fx.session_start).num_seconds();
    (secs.div_euclid(i64::from(fx.bar_seconds.max(1)))).clamp(0, last) as u32
}

fn output(e: &EventEnvelope) -> &Value {
    &e.payload["output"]
}

/// Severity label of a challenger objection, `None` when it is not an objection.
fn dissent_severity(e: &EventEnvelope) -> Option<&'static str> {
    let out = output(e);
    if out["kind"] != "challenger" {
        return None;
    }
    let objections = out["objections"].as_array().map_or(0, Vec::len);
    let label = match out["severity"].as_str()? {
        "minor" => "Low",
        "material" => "Medium",
        "hard" => "High",
        _ => return None,
    };
    (objections > 0).then_some(label)
}

fn tool_kind(e: &EventEnvelope) -> &'static str {
    match e.payload["tool_calls"].as_array() {
        Some(calls) if !calls.is_empty() => "tool",
        _ => "think",
    }
}

fn is_human(e: &EventEnvelope) -> bool {
    e.producer == "account.admission"
}

fn rule(e: &EventEnvelope) -> Option<&str> {
    (e.event_type == EventType::ExitTriggered)
        .then(|| e.payload["rule"].as_str())
        .flatten()
}

/// Adds `[start, end)` of `kind`, merging with an adjacent segment of the same kind.
fn push_seg(segs: &mut Vec<LaneSegDto>, start: u32, end: Option<u32>, kind: &str) {
    if let Some(last) = segs.last_mut() {
        if last.kind == kind && last.end_bar.is_some_and(|e| e >= start) {
            last.end_bar = match (last.end_bar, end) {
                (Some(a), Some(b)) => Some(a.max(b)),
                _ => None,
            };
            return;
        }
    }
    segs.push(LaneSegDto {
        start_bar: start,
        end_bar: end,
        kind: kind.into(),
    });
}

fn covers(s: &LaneSegDto, bar: u32) -> bool {
    s.start_bar <= bar && s.end_bar.is_none_or(|e| bar < e)
}

struct Facts {
    strategy_bar: Option<u32>,
    gate_bar: Option<u32>,
    ack_bar: Option<u32>,
    declined_bar: Option<u32>,
    expired_bar: Option<u32>,
    scale_out_bar: Option<u32>,
    exit_start: Option<u32>,
    cancel_bar: Option<u32>,
    flatten_bar: Option<u32>,
    final_target_bar: Option<u32>,
    last_bar: u32,
}

fn facts(input: &RoomInput) -> Facts {
    let fx = input.fx;
    let first = |pred: &dyn Fn(&EventEnvelope) -> bool| {
        input
            .events
            .iter()
            .filter(|e| pred(e))
            .map(|e| event_bar(fx, e))
            .min()
    };
    let close_bar = closing_fill(input.fills).map(|f| f.bar);
    let flatten = first(&|e| e.event_type == EventType::FlattenPlanned && is_human(e));
    let exit_rule = first(&|e| rule(e).is_some_and(|r| r != "scale_out"));
    Facts {
        strategy_bar: first(&|e| e.event_type == EventType::StrategySelected),
        gate_bar: first(&|e| e.event_type == EventType::RunAbstained),
        ack_bar: first(&|e| e.event_type == EventType::OrderAcknowledged && e.display.is_some()),
        declined_bar: first(&|e| e.event_type == EventType::ApprovalDeclined),
        expired_bar: first(&|e| e.event_type == EventType::ApprovalExpired),
        scale_out_bar: first(&|e| rule(e) == Some("scale_out")),
        exit_start: [exit_rule, flatten]
            .into_iter()
            .flatten()
            .min()
            .or(close_bar),
        cancel_bar: first(&|e| e.event_type == EventType::OrderCancelRequested && is_human(e)),
        flatten_bar: flatten,
        final_target_bar: first(&|e| rule(e) == Some("final_target")),
        last_bar: input
            .events
            .iter()
            .map(|e| event_bar(fx, e))
            .chain(input.fills.iter().map(|f| f.bar))
            .max()
            .unwrap_or(0),
    }
}

/// The sell that brings the position back to zero.
fn closing_fill(fills: &[RoomFill]) -> Option<&RoomFill> {
    let mut held = 0;
    fills.iter().find(|f| {
        held += f.qty;
        f.qty < 0 && held == 0
    })
}

fn phases(input: &RoomInput, f: &Facts) -> Vec<PhaseDto> {
    let phase = |a: u32, b: Option<u32>, n: &str| PhaseDto {
        start_bar: Some(a),
        end_bar: b,
        name: n.into(),
        started: true,
    };
    if let Some(gate) = f.gate_bar {
        return vec![
            phase(0, Some(gate), "Research"),
            phase(gate, Some(gate + 1), "Blocked"),
        ];
    }
    let mut out = vec![phase(0, f.strategy_bar, "Research")];
    let Some(decide) = f.strategy_bar else {
        return close_open(out, input, f);
    };
    let decided = f
        .ack_bar
        .or(f.declined_bar.map(|b| b + 1))
        .or(f.expired_bar.map(|b| b + 1));
    out.push(phase(decide, decided, "Decide"));
    let Some(enter) = f.ack_bar else {
        return close_open(out, input, f);
    };
    let bought: i64 = input
        .fills
        .iter()
        .filter(|x| x.qty > 0)
        .map(|x| x.qty)
        .sum();
    let wanted = input.proposal.map_or(i64::MAX, |p| p.quantity);
    let last_buy = input
        .fills
        .iter()
        .filter(|x| x.qty > 0)
        .map(|x| x.bar)
        .max();
    let entered = match last_buy {
        Some(b) if bought >= wanted => Some(b + 1),
        _ => f.exit_start.or(f.cancel_bar.map(|b| b + 1)),
    };
    out.push(phase(enter, entered, "Enter"));
    let Some(manage) = entered.filter(|_| last_buy.is_some()) else {
        return close_open(out, input, f);
    };
    if f.exit_start.is_none_or(|x| x > manage) {
        out.push(phase(manage, f.exit_start, "Manage"));
    }
    if let Some(exit) = f.exit_start {
        let closed = closing_fill(input.fills).map(|c| c.bar + 1);
        out.push(phase(exit.max(manage), closed, "Exit"));
    }
    close_open(out, input, f)
}

/// A finished run leaves no phase open; an unfinished one lists the phases still ahead of it.
/// A declined or expired decision ends the plan at Decide.
fn close_open(mut out: Vec<PhaseDto>, input: &RoomInput, f: &Facts) -> Vec<PhaseDto> {
    if terminal(input.status) {
        for p in &mut out {
            if p.end_bar.is_none() {
                let start = p.start_bar.unwrap_or_default();
                p.end_bar = Some((f.last_bar + 1).max(start + 1));
            }
        }
        return out;
    }
    const PLAN: [&str; 5] = ["Research", "Decide", "Enter", "Manage", "Exit"];
    let last = out
        .iter()
        .filter_map(|p| PLAN.iter().position(|n| *n == p.name))
        .max()
        .unwrap_or(0);
    let stop = if f.declined_bar.or(f.expired_bar).is_some() {
        1
    } else {
        PLAN.len() - 1
    };
    let windows = planned_windows(input, f);
    let len = input.fx.bars.len().max(1) as u32;
    // An open phase runs to the clock's bar: the next one cannot start before the bar after it.
    let mut cursor = out.last().map_or(0, |p| match p.end_bar {
        Some(end) => end,
        None => (p.start_bar.unwrap_or_default() + 1).max(input.clock_bar + 1),
    });
    for (i, name) in PLAN.iter().enumerate().take(stop + 1).skip(last + 1) {
        let (start_bar, end_bar) = match windows {
            Some(w) => {
                let (a, b) = w[i];
                let start = a.max(cursor).min(len - 1);
                let end = b.min(len).max(start + 1);
                cursor = end;
                (Some(start), Some(end))
            }
            None => (None, None),
        };
        out.push(PhaseDto {
            start_bar,
            end_bar,
            name: (*name).into(),
            started: false,
        });
    }
    out
}

/// `[start, end)` of Research, Decide, Enter, Manage and Exit as the proposal plans them; `None`
/// before there is a proposal. Decide ends at the decision expiry (sim time). Enter takes the
/// acknowledgement bar plus `review_after_entry_bars` (the first position review comes that many
/// bars after the entry), Manage runs to the time stop, and Exit is the time stop's bar. No
/// strategy defines an entry lifetime in bars; this is a layout rule for the planned buttons.
fn planned_windows(input: &RoomInput, f: &Facts) -> Option<[(u32, u32); 5]> {
    let p = input.proposal?;
    let policy = &p.exit_policy;
    let proposed = proposed_bar(input, p);
    let decide_start = f.strategy_bar.unwrap_or(proposed);
    let expiry = input.fx.at_bar(p.expires_at).max(proposed + 1);
    let enter = (expiry, expiry + 1 + policy.review_after_entry_bars);
    let stop = policy.time_stop_bar;
    Some([
        (0, decide_start),
        (decide_start, expiry),
        enter,
        (enter.1, stop),
        (stop, stop + 1),
    ])
}

/// The bar the proposal was made: its `proposal.created` event, else its decision time.
fn proposed_bar(input: &RoomInput, p: &Proposal) -> u32 {
    input
        .events
        .iter()
        .find(|e| e.event_type == EventType::ProposalCreated)
        .map_or(input.fx.at_bar(p.decided_at), |e| event_bar(input.fx, e))
}

fn position_by_bar(input: &RoomInput) -> Vec<Option<PositionAtBarDto>> {
    (0..input.fx.bars.len() as u32)
        .map(|k| {
            (k <= input.clock_bar).then(|| {
                let fills: Vec<RoomFill> =
                    input.fills.iter().filter(|f| f.bar <= k).cloned().collect();
                PositionAtBarDto {
                    shares: fills.iter().map(|f| f.qty).sum(),
                    avg_entry_price: avg_entry_price(&fills),
                }
            })
        })
        .collect()
}

fn trade(input: &RoomInput) -> Option<TradeEntryDto> {
    let bought: i64 = input
        .fills
        .iter()
        .filter(|f| f.qty > 0)
        .map(|f| f.qty)
        .sum();
    avg_entry_price(input.fills).map(|avg| TradeEntryDto {
        entry_avg_price: avg,
        entry_qty: bought,
    })
}

fn lanes(input: &RoomInput, f: &Facts) -> Vec<LaneDto> {
    let fx = input.fx;
    let ended = terminal(input.status);
    let mut lanes: Vec<LaneDto> = RoleKey::ALL
        .into_iter()
        .map(|role| {
            let i = role.index();
            let mut segs = Vec::new();
            for e in input.events.iter().filter(|e| e.tape) {
                if let Some(d) = e.display.as_ref().filter(|d| d.role == i) {
                    push_seg(&mut segs, d.bar, Some(d.bar + 1), tool_kind(e));
                }
            }
            let end = segs.iter().filter_map(|s| s.end_bar).max();
            // Research roles 1-4 report once; the others work until the run ends.
            let once = (1..=4).contains(&i);
            LaneDto {
                role: i,
                name: role.display_name().into(),
                done_bar: if ended || once { end } else { None },
                segs,
            }
        })
        .collect();
    let mut gateway = Vec::new();
    for d in input.events.iter().filter_map(|e| e.display.as_ref()) {
        if d.role == GATEWAY {
            push_seg(&mut gateway, d.bar, Some(d.bar + 1), "tool");
        }
    }
    lanes.push(LaneDto {
        role: GATEWAY,
        name: gateway_name(input.environment).into(),
        done_bar: ended
            .then(|| gateway.iter().filter_map(|s| s.end_bar).max())
            .flatten(),
        segs: gateway,
    });
    let mut you = Vec::new();
    let asked = input
        .events
        .iter()
        .find(|e| e.event_type == EventType::ApprovalRequested)
        .map(|e| event_bar(fx, e));
    let answered = input
        .events
        .iter()
        .find(|e| {
            (e.event_type == EventType::ApprovalGranted && e.payload["disposition"] == "approved")
                || e.event_type == EventType::ApprovalDeclined
        })
        .map(|e| event_bar(fx, e));
    if let Some(a) = asked {
        match (answered, f.expired_bar) {
            (Some(x), _) => {
                if x > a {
                    push_seg(&mut you, a, Some(x), "wait");
                }
                push_seg(&mut you, x, Some(x + 1), "answer");
            }
            (None, Some(x)) => push_seg(&mut you, a, Some(x + 1), "wait"),
            (None, None) if ended => push_seg(&mut you, a, Some(f.last_bar + 1), "wait"),
            (None, None) => push_seg(&mut you, a, None, "wait"),
        }
    }
    for e in input.events.iter().filter(|e| is_human(e)) {
        if matches!(
            e.event_type,
            EventType::FlattenPlanned | EventType::OrderCancelRequested
        ) {
            let b = event_bar(fx, e);
            push_seg(&mut you, b, Some(b + 1), "answer");
        }
    }
    you.sort_by_key(|s| s.start_bar);
    lanes.push(LaneDto {
        role: YOU,
        name: "You".into(),
        done_bar: ended
            .then(|| you.iter().filter_map(|s| s.end_bar).max())
            .flatten(),
        segs: you,
    });
    lanes
}

fn gateway_name(env: Environment) -> &'static str {
    match env {
        Environment::Paper => "Paper gateway",
        Environment::Live => "Broker gateway",
    }
}

fn crew(input: &RoomInput, lanes: &[LaneDto]) -> Vec<CrewDto> {
    let bar = input.clock_bar;
    let ended = terminal(input.status);
    lanes
        .iter()
        .filter(|l| l.role >= 0)
        .map(|l| {
            let state = if let Some(s) = l.segs.iter().find(|s| covers(s, bar)) {
                s.kind.clone()
            } else if l.done_bar.is_some_and(|d| bar >= d) {
                "done".into()
            } else if ended || l.segs.first().is_some_and(|s| s.start_bar <= bar) {
                "idle".into()
            } else {
                "queued".into()
            };
            CrewDto {
                role: l.role,
                state,
            }
        })
        .collect()
}

fn reported(input: &RoomInput, role: i16) -> bool {
    input
        .events
        .iter()
        .any(|e| e.tape && e.display.as_ref().is_some_and(|d| d.role == role))
}

fn votes(input: &RoomInput) -> Vec<VoteDto> {
    let dissent = input.events.iter().any(|e| dissent_severity(e).is_some());
    RoleKey::ALL
        .into_iter()
        .map(|role| {
            let i = role.index();
            let stance = if role == RoleKey::Challenger && dissent {
                "dissent"
            } else if i <= RoleKey::PortfolioPlanner.index() && reported(input, i) {
                "support"
            } else {
                "standby"
            };
            VoteDto {
                role: i,
                stance: stance.into(),
            }
        })
        .collect()
}

/// The plan revision in force at `bar` (at least v1).
fn revision_at(f: &Facts, trailing_after_scale_out: bool, bar: u32) -> u32 {
    match f.scale_out_bar {
        Some(s) if trailing_after_scale_out && bar >= s => 2,
        _ => 1,
    }
}

fn dissents(input: &RoomInput, f: &Facts) -> Vec<DissentDto> {
    let fx = input.fx;
    let after_scale = input
        .proposal
        .is_none_or(|p| p.exit_policy.trailing_exit.after_scale_out);
    input
        .events
        .iter()
        .filter_map(|e| {
            let severity = dissent_severity(e)?;
            let bar = event_bar(fx, e);
            let claim = output(e)["objections"]
                .as_array()?
                .iter()
                .filter_map(|o| o["claim"].as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let answer = input
                .events
                .iter()
                .filter(|p| p.seq > e.seq && output(p)["kind"] == "portfolio_planner")
                .find_map(|p| output(p)["explanation"].as_str())
                .map(str::to_owned);
            let topic = output(e)["objections"][0]["type"]
                .as_str()
                .map(|t| t.replace('_', " ").to_lowercase());
            let summary = Some(e.summary.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            Some(DissentDto {
                role: RoleKey::Challenger.index(),
                severity: severity.into(),
                bar,
                on_plan: format!("v{}", revision_at(f, after_scale, bar)),
                claim,
                topic,
                answer,
                summary,
            })
        })
        .collect()
}

fn avg_entry(fills: &[RoomFill]) -> Option<Decimal> {
    let (qty, cost) = fills
        .iter()
        .filter(|f| f.qty > 0)
        .fold((0i64, Decimal::ZERO), |(q, c), f| {
            (q + f.qty, c + Decimal::from(f.qty) * f.price)
        });
    (qty > 0).then(|| cost / Decimal::from(qty))
}

/// The average entry price of the bought shares, 2 dp half-even; `None` before a buy.
pub fn avg_entry_price(fills: &[RoomFill]) -> Option<String> {
    avg_entry(fills).map(fmt2)
}

fn plan(input: &RoomInput, f: &Facts) -> Option<PlanDto> {
    let p = input.proposal?;
    let fx = input.fx;
    let policy = &p.exit_policy;
    let avg = avg_entry(input.fills);
    // Before a fill, planned amounts use the scenario's expected entry for the fixture instrument.
    let entry_ref = avg.unwrap_or(if p.instrument_id == fx.primary_instrument {
        fx.expected_entry_price
    } else {
        p.limit_price
    });
    let bought: i64 = input
        .fills
        .iter()
        .filter(|x| x.qty > 0)
        .map(|x| x.qty)
        .sum();
    let scale_qty = policy.scale_out.quantity.min(p.quantity);
    let rest = p.quantity - scale_qty;
    let after_scale = policy.trailing_exit.after_scale_out;
    let revision = revision_at(f, after_scale, input.clock_bar);
    let proposed = proposed_bar(input, p);
    let v2_bar = f.scale_out_bar.unwrap_or(input.clock_bar);
    let level = |kind: &str, price: Decimal, qty: i64, pnl: Option<Decimal>| PlanLevelDto {
        kind: kind.into(),
        price: fmt2(price),
        qty,
        pnl: pnl.map(fmt2),
        from_bar: proposed,
        hit_bar: None,
    };
    let in_v2 = |l: PlanLevelDto| PlanLevelDto {
        from_bar: v2_bar,
        ..l
    };
    let trail = policy.trailing_exit.trigger_close_lte;
    let stop = policy.protective_stop.trigger;
    let mut levels = vec![
        level(
            "target1",
            policy.scale_out.trigger_close_gte,
            scale_qty,
            Some(Decimal::from(scale_qty) * (policy.scale_out.trigger_close_gte - entry_ref)),
        ),
        match avg {
            Some(a) => level("entry", a, bought, None),
            None => level("entry", p.limit_price, p.quantity, None),
        },
    ];
    let raised = level(
        "stop_raised",
        trail,
        rest,
        Some(Decimal::from(rest) * (trail - entry_ref)),
    );
    // Ennead_8: Target 2 sells the remainder; it stays on the plan in v2 with its first bar.
    let target2 = policy.final_target.as_ref().map(|ft| ft.trigger_close_gte);
    if let Some(t2) = target2 {
        levels.push(PlanLevelDto {
            hit_bar: Some(f.final_target_bar),
            ..level(
                "target2",
                t2,
                rest,
                Some(Decimal::from(rest) * (t2 - entry_ref)),
            )
        });
    }
    if revision >= 2 {
        levels.push(in_v2(raised));
        levels.push(in_v2(level("old_stop", stop, rest, None)));
    } else {
        if !after_scale {
            levels.push(raised);
        }
        levels.push(level("stop", stop, p.quantity, Some(-p.planned_loss)));
    }
    levels.sort_by(|a, b| {
        let price = |l: &PlanLevelDto| l.price.parse::<Decimal>().unwrap_or_default();
        price(b).cmp(&price(a))
    });
    // Overnight (design 5): the session time stop is read first; no calendar here, so it is said
    // in sessions, never as a guessed date.
    let out_by = execution::plan::session_time_limit(policy)
        .unwrap_or_else(|| format!("{} ET", bar_label_et(policy.time_stop_bar)));
    let mut revisions = vec![PlanRevisionDto {
        revision: 1,
        bar: proposed,
        text: match target2 {
            Some(t2) => format!(
                "Plan v1: buy up to {} shares at a {} limit. Stop {}. Sell {} at {} and the rest \
                 at {}, or exit the rest on a close at or below {}{}. Out by {out_by}.",
                p.quantity,
                usd(p.limit_price),
                usd(stop),
                scale_qty,
                usd(policy.scale_out.trigger_close_gte),
                usd(t2),
                usd(trail),
                if after_scale { " after that sale" } else { "" },
            ),
            None => format!(
                "Plan v1: buy up to {} shares at a {} limit. Stop {}. Sell {} at {}, then exit \
                 the rest on a close at or below {}{}. Out by {out_by}.",
                p.quantity,
                usd(p.limit_price),
                usd(stop),
                scale_qty,
                usd(policy.scale_out.trigger_close_gte),
                usd(trail),
                if after_scale { " after that sale" } else { "" },
            ),
        },
    }];
    if revision >= 2 {
        revisions.push(PlanRevisionDto {
            revision: 2,
            bar: v2_bar,
            text: format!(
                "Plan v2: the scale-out armed the trailing exit. The last {rest} shares exit on a \
                 close at or below {}, {} against the entry. The broker stop stays at {}.",
                usd(trail),
                signed_usd(Decimal::from(rest) * (trail - entry_ref)),
                usd(stop),
            ),
        });
    }
    let mut invalidations = Vec::new();
    if revision >= 2 || !after_scale {
        invalidations.push(format!("A one-minute close is at or below {}", usd(trail)));
    }
    invalidations.push(format!(
        "The price trades at or below the {} stop",
        usd(stop)
    ));
    invalidations.push(match policy.time_stop_session {
        Some(_) => format!("It is still held at {out_by}"),
        None => format!("It is still open at {out_by}"),
    });
    Some(PlanDto {
        revision,
        time_limit_bar: policy.time_stop_bar,
        time_limit_label: out_by,
        levels,
        revisions,
        invalidations,
    })
}

/// `plan` at every bar of the session: the projection of the events and fills up to the bar with
/// the clock at the bar. `None` before the proposal's bar and after the clock.
fn plan_by_bar(input: &RoomInput) -> Vec<Option<PlanDto>> {
    let fx = input.fx;
    let from = input.proposal.map(|p| proposed_bar(input, p));
    (0..fx.bars.len() as u32)
        .map(|k| {
            if k > input.clock_bar || from.is_none_or(|b| k < b) {
                return None;
            }
            let events: Vec<EventEnvelope> = input
                .events
                .iter()
                .filter(|e| event_bar(fx, e) <= k)
                .cloned()
                .collect();
            let fills: Vec<RoomFill> = input.fills.iter().filter(|f| f.bar <= k).cloned().collect();
            let cut = RoomInput {
                fx,
                environment: input.environment,
                status: input.status,
                clock_bar: k,
                events: &events,
                proposal: input.proposal,
                fills: &fills,
                attempts: input.attempts,
                extras: input.extras,
            };
            plan(&cut, &facts(&cut))
        })
        .collect()
}

/// The strategy card's text from the fixture's candidate copy of the chosen and runner-up pairs.
/// Nothing is written when the fixture has no copy for an instrument.
fn proposal_extras(input: &RoomInput) -> Option<ProposalExtrasDto> {
    let p = input.proposal?;
    let copy = |instrument: &str| {
        input
            .fx
            .candidate_copy_entries()
            .find(|(k, _)| *k == instrument)
            .map(|(_, v)| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let name = |version: &str| {
        input
            .extras
            .strategy_names
            .iter()
            .find(|(v, _)| v == version)
            .map(|(_, n)| n.clone())
    };
    let symbol = |instrument: &str| {
        input
            .extras
            .symbols
            .iter()
            .find(|(i, _)| i == instrument)
            .map(|(_, s)| s.clone())
            .unwrap_or_else(|| {
                instrument
                    .rsplit(':')
                    .next()
                    .unwrap_or(instrument)
                    .to_owned()
            })
    };
    // The runner-up's note: the strategy selector's recorded explanation, else the fixture's
    // candidate copy of its instrument, else none. Text only.
    let selector_note = input
        .events
        .iter()
        .filter(|e| e.producer == "research.strategy_selector")
        .find_map(|e| {
            output(e)["explanation"]
                .as_str()
                .map(str::trim)
                .map(str::to_owned)
        })
        .filter(|s| !s.is_empty());
    let runner_up_note = p.runner_up.as_ref().and_then(|r| copy(&r.instrument_id));
    let extras = ProposalExtrasDto {
        rationale: copy(&p.instrument_id),
        runner_up_note: runner_up_note.clone(),
        chosen: name(&p.strategy_version).map(|n| ChosenDto {
            name: n,
            strategy_version: p.strategy_version.clone(),
            score_bp: fmt2(p.score_bp),
        }),
        runner_up: Some(p.runner_up.as_ref().map(|r| RunnerUpDto {
            name: name(&r.strategy_version).unwrap_or_else(|| r.strategy_version.clone()),
            symbol: symbol(&r.instrument_id),
            strategy_version: r.strategy_version.clone(),
            score_bp: fmt2(r.score_bp),
            note: selector_note.clone().or(runner_up_note),
        })),
    };
    Some(extras)
}

fn signed_usd(d: Decimal) -> String {
    if d.is_sign_negative() && !d.is_zero() {
        format!("−{}", usd(-d))
    } else {
        format!("+{}", usd(d))
    }
}

fn quote(input: &RoomInput) -> QuoteDto {
    quote_at(input.fx, input.clock_bar)
}

fn quote_by_bar(input: &RoomInput) -> Vec<Option<QuoteDto>> {
    (0..input.fx.bars.len() as u32)
        .map(|k| (k <= input.clock_bar).then(|| quote_at(input.fx, k)))
        .collect()
}

/// Close of `bar` and its change against the session's first open.
fn quote_at(fx: &RoomSession, bar: u32) -> QuoteDto {
    let rows = &fx.bars;
    let base = rows.first().map_or(Decimal::ZERO, |r| r.1);
    let last = close_at(fx, bar);
    let change = last - base;
    let pct = if base.is_zero() {
        Decimal::ZERO
    } else {
        change / base * Decimal::ONE_HUNDRED
    };
    QuoteDto {
        last: fmt2(last),
        change: fmt2(change),
        change_pct: fmt2(pct),
    }
}

fn close_at(fx: &RoomSession, bar: u32) -> Decimal {
    let rows = &fx.bars;
    rows.iter()
        .rev()
        .find(|r| r.0 <= bar)
        .or(rows.first())
        .map_or(Decimal::ZERO, |r| r.4)
}

fn pnl_by_bar(input: &RoomInput) -> Vec<Option<String>> {
    (0..input.fx.bars.len() as u32)
        .map(|k| {
            if k > input.clock_bar {
                return None;
            }
            let fills: Vec<&RoomFill> = input.fills.iter().filter(|f| f.bar <= k).collect();
            if fills.is_empty() {
                return None;
            }
            let cash: Decimal = fills
                .iter()
                .map(|f| -Decimal::from(f.qty) * f.price - f.fee)
                .sum();
            let held: i64 = fills.iter().map(|f| f.qty).sum();
            Some(fmt2(cash + Decimal::from(held) * close_at(input.fx, k)))
        })
        .collect()
}

fn spend_by_bar(input: &RoomInput) -> Vec<Option<String>> {
    let fx = input.fx;
    let mut by_attempt: HashMap<String, u32> = HashMap::new();
    let mut by_role: HashMap<String, u32> = HashMap::new();
    for e in input.events {
        let bar = event_bar(fx, e);
        for id in e.payload["usage_attempt_ids"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if let Some(id) = id.as_str() {
                by_attempt.entry(id.to_owned()).or_insert(bar);
            }
        }
        if let Some(role) = e.producer.strip_prefix("research.") {
            by_role.insert(role.to_owned(), bar);
        }
    }
    let at: Vec<(u32, Decimal)> = input
        .attempts
        .iter()
        .map(|a| {
            let bar = by_attempt
                .get(&a.attempt_id.to_string())
                .or_else(|| by_role.get(&a.role))
                .copied()
                .unwrap_or(input.clock_bar);
            (bar.min(input.clock_bar), a.cost)
        })
        .collect();
    (0..fx.bars.len() as u32)
        .map(|k| {
            (k <= input.clock_bar).then(|| {
                crate::runs_read::fmt2_or_finer(
                    at.iter().filter(|(b, _)| *b <= k).map(|(_, c)| *c).sum(),
                )
            })
        })
        .collect()
}

fn transcript(input: &RoomInput) -> Vec<TranscriptRowDto> {
    let fx = input.fx;
    let env = input.environment.as_str();
    let terms = input.proposal.map(|p| {
        format!(
            "{} {} at up to {}",
            p.quantity,
            p.symbol,
            usd(p.limit_price)
        )
    });
    let mut rows = Vec::new();
    let row =
        |e: &EventEnvelope, bar: u32, role: i16, kind: &str, title: String, detail: String| {
            TranscriptRowDto {
                seq: e.seq,
                event_id: e.event_id.to_string(),
                bar,
                role,
                kind: kind.into(),
                title,
                detail,
                qty: 0,
                price: Decimal::ZERO,
            }
        };
    let mut flatten_bars = Vec::new();
    // decisions.rs appends `risk.rejected` then `run.abstained`, which already renders "Entry
    // blocked": the abstained row carries the binding sentence instead of a second row.
    let abstained = input
        .events
        .iter()
        .any(|e| e.event_type == EventType::RunAbstained);
    let binding = input
        .events
        .iter()
        .filter(|e| e.event_type == EventType::RiskRejected)
        .find_map(|e| binding_sentence(&e.payload));
    for e in input.events {
        let bar = event_bar(fx, e);
        match (e.event_type, &e.display) {
            (EventType::ApprovalDeclined, Some(_)) => rows.push(row(
                e,
                bar,
                YOU,
                "Answered",
                "You declined".into(),
                "Nothing was sent.".into(),
            )),
            (EventType::ApprovalRequested, None) => rows.push(row(
                e,
                bar,
                RoleKey::PortfolioPlanner.index(),
                "Asked",
                "Approval requested".into(),
                match &terms {
                    Some(t) => format!("Asked you to approve buying {t}, or decline."),
                    None => "Asked you to approve the proposal, or decline.".into(),
                },
            )),
            (EventType::ApprovalGranted, None) if e.payload["disposition"] == "approved" => {
                rows.push(row(
                    e,
                    bar,
                    YOU,
                    "Answered",
                    "You approved".into(),
                    format!("The {env} order was released to the gateway."),
                ));
                if let Some(detail) = plan_changed(&e.payload["amendment"]) {
                    rows.push(row(
                        e,
                        bar,
                        YOU,
                        "Answered",
                        "You changed the plan".into(),
                        detail,
                    ));
                }
            }
            (EventType::ApprovalGranted, None) => rows.push(row(
                e,
                bar,
                RoleKey::PortfolioPlanner.index(),
                "Decision",
                "Cleared to trade".into(),
                match (input.proposal, input.extras.mandate_limits) {
                    (Some(p), Some((planned_limit, stress_limit))) => format!(
                        "Every limit you set was rechecked: {} planned loss against {}, {} gap case against {}. No approval is needed under this mandate.",
                        usd(p.planned_loss),
                        usd(planned_limit),
                        usd(p.stress_loss),
                        usd(stress_limit)
                    ),
                    _ => "Every limit you set was rechecked. No approval is needed under this mandate."
                        .into(),
                },
            )),
            (EventType::FlattenPlanned, None) if is_human(e) && !flatten_bars.contains(&bar) => {
                flatten_bars.push(bar);
                // Entry shares still working at the flatten: approved but not yet bought.
                let bought: i64 = input
                    .fills
                    .iter()
                    .filter(|f| f.qty > 0 && f.bar <= bar)
                    .map(|f| f.qty)
                    .sum();
                let working = input.proposal.map_or(0, |p| (p.quantity - bought).max(0));
                rows.push(row(
                    e,
                    bar,
                    YOU,
                    "Answered",
                    "You flattened".into(),
                    if working > 0 {
                        format!(
                            "Cancel the {working} working shares and sell everything at market."
                        )
                    } else {
                        "Sell everything at market.".into()
                    },
                ));
            }
            (EventType::OrderCancelRequested, None) if is_human(e) => rows.push(row(
                e,
                bar,
                YOU,
                "Answered",
                "You cancelled".into(),
                "The working order was pulled before any fill.".into(),
            )),
            // Wave 3 UI2: the mock's "Entry blocked" Gate row (Ennead_10 line 868).
            (EventType::RiskRejected, None) if !abstained => rows.push(row(
                e,
                bar,
                RoleKey::PortfolioPlanner.index(),
                "Gate",
                "Entry blocked".into(),
                risk_rejected_detail(&e.payload),
            )),
            (EventType::EntrySkipped, None) => rows.push(row(
                e,
                bar,
                GATEWAY,
                "Gate",
                "Entry skipped".into(),
                entry_skipped_detail(&e.payload),
            )),
            // The mock's "You cancelled" Answered row (Ennead_10 line 883).
            (EventType::OperatorCommand, None) => {
                let (title, detail) = operator_command_row(&e.payload);
                rows.push(row(e, bar, YOU, "Answered", title.into(), detail));
            }
            _ => {}
        }
        let Some(d) = e.display.as_ref().filter(|_| e.tape) else {
            continue;
        };
        let kind = if dissent_severity(e).is_some() {
            "Dissent".to_string()
        } else if e.event_type == EventType::ProposalCreated {
            "Plan".to_string()
        } else {
            d.kind.as_str().to_string()
        };
        let detail = match (&binding, e.event_type) {
            (Some(b), EventType::RunAbstained) => format!("{} {b}", d.detail),
            _ => d.detail.clone(),
        };
        rows.push(TranscriptRowDto {
            qty: d.qty,
            price: d.price,
            ..row(e, d.bar, d.role, &kind, d.title.clone(), detail)
        });
    }
    // Stable: rows of one bar keep the trace order.
    rows.sort_by_key(|r| r.bar);
    rows
}

/// The refusal's message, then the binding limit and its quantity when the sizing was explained.
fn risk_rejected_detail(p: &Value) -> String {
    let message = p["message"].as_str().unwrap_or("Risk refused the entry.");
    match binding_sentence(p) {
        Some(b) => format!("{message} {b}"),
        None => message.to_string(),
    }
}

fn binding_sentence(p: &Value) -> Option<String> {
    let (b, q) = (p["binding"].as_str()?, p["quantity"].as_i64()?);
    Some(format!(
        "The binding limit was {}: {q} shares.",
        b.replace('_', " ")
    ))
}

fn entry_skipped_detail(p: &Value) -> String {
    let why = match p["code"].as_str() {
        Some("SKIPPED_PRICE") => "The ask moved past the limit price. ",
        Some("STALE_DATA") => "The quote was too old to send on. ",
        Some("BID_AT_STOP") => "The bid was at or below the stop. ",
        _ => "",
    };
    let checks = match p["refusals"].as_i64() {
        Some(n) if n > 0 => format!(" after {n} refused checks"),
        _ => String::new(),
    };
    format!("{why}The entry expired unsent{checks}; no shares were bought and it is recorded as a missed opportunity.")
}

/// (title, detail) of an `operator.command`: what you asked and what was sent.
fn operator_command_row(p: &Value) -> (&'static str, String) {
    let title = match p["action"].as_str() {
        Some("TakeProfitQty" | "TakeProfitPercent") => "You took profit",
        Some("CloseAll") => "You closed the position",
        Some("TakeControl") => "You took control",
        Some("ResumeAuto") => "You handed control back",
        _ => "You sent a command",
    };
    let qty = p["qty"].as_i64().unwrap_or(0);
    let detail = match p["status"].as_str() {
        Some("Rejected") => "The command was refused. Nothing was sent.".to_string(),
        Some("AlreadyFlat") => "The position was already flat. Nothing was sent.".to_string(),
        _ if qty > 0 => format!("Sell {qty} shares at market."),
        _ => "Nothing was sent.".to_string(),
    };
    (title, detail)
}

/// "Stop $49.50 → $49.60. Target 2 $51.10 → $51.00. Planned loss $20.80." from an
/// `approval.granted` amendment; the parts that did not change are omitted (A §4.8).
fn plan_changed(a: &Value) -> Option<String> {
    let money = |k: &str| a[k].as_str().and_then(|v| v.parse::<Decimal>().ok());
    let planned = money("planned_loss")?;
    let mut parts = Vec::new();
    if let (Some(from), Some(to)) = (money("crew_stop"), money("stop_trigger")) {
        if from != to {
            parts.push(format!("Stop {} → {}.", usd(from), usd(to)));
        }
    }
    if let (Some(from), Some(to)) = (money("crew_target2"), money("target2")) {
        if from != to {
            parts.push(format!("Target 2 {} → {}.", usd(from), usd(to)));
        }
    }
    parts.push(format!("Planned loss {}.", usd(planned)));
    Some(parts.join(" "))
}

/// The research role of an event (`research.<role>`), as its role index.
fn research_role(e: &EventEnvelope) -> Option<i16> {
    let key = e.producer.strip_prefix("research.")?;
    RoleKey::ALL
        .iter()
        .find(|r| r.key() == key)
        .map(|r| r.index())
}

/// The bar the path cuts at (A §5.5), applied to thoughts and handoffs after the clock filter:
/// (bar, inclusive). Declined and cancelled keep `bar <= cut`; flattened keeps `bar < cut`.
fn cut(f: &Facts, input: &RoomInput) -> Option<(u32, bool)> {
    if let Some(b) = f.declined_bar {
        return Some((b, true));
    }
    if let Some(b) = f.flatten_bar {
        return Some((b, false));
    }
    if let Some(b) = f
        .cancel_bar
        .filter(|_| !input.fills.iter().any(|x| x.qty > 0))
    {
        return Some((b, true));
    }
    None
}

fn kept(c: Option<(u32, bool)>, bar: u32) -> bool {
    match c {
        None => true,
        Some((b, true)) => bar <= b,
        Some((b, false)) => bar < b,
    }
}

/// One thought per research role event (its summary) and the Market runs' no-model-call reasons.
/// An abstained run keeps the coordinator and roles 1-3 up to the abstain bar, plus the role whose
/// event abstained it.
fn thoughts(input: &RoomInput, f: &Facts) -> Vec<ThoughtDto> {
    let fx = input.fx;
    let fixture = !fx.role_lines.is_empty();
    let c = cut(f, input);
    input
        .events
        .iter()
        .filter_map(|e| {
            let bar = event_bar(fx, e);
            if let Some(role) = research_role(e) {
                if e.summary.trim().is_empty() {
                    return None;
                }
                if let Some(gate) = f.gate_bar {
                    let abstaining = output(e)["abstain"].as_bool().unwrap_or(false);
                    if bar > gate || (role > 3 && !abstaining) {
                        return None;
                    }
                }
                return Some(ThoughtDto {
                    seq: e.seq,
                    bar,
                    role,
                    text: e.summary.clone(),
                    origin: if fixture { "fixture" } else { "model" }.into(),
                    untrusted: !fixture,
                });
            }
            if e.event_type == EventType::UsageRecorded && e.payload["model_call"] == false {
                let role = RoleKey::ALL
                    .iter()
                    .find(|r| Some(r.key()) == e.payload["role"].as_str())?
                    .index();
                return Some(ThoughtDto {
                    seq: e.seq,
                    bar,
                    role,
                    text: e.summary.clone(),
                    origin: "no_model_call".into(),
                    untrusted: false,
                });
            }
            None
        })
        .filter(|t| kept(c, t.bar))
        .collect()
}

/// Who handed what to whom (A §5.5): research causes, the coordinator's work plan, the challenger's
/// objection to the planner (a tension edge) and the server's approval, fill, exit and close edges.
fn handoffs(input: &RoomInput, f: &Facts) -> Vec<HandoffDto> {
    let fx = input.fx;
    let role_of: HashMap<String, i16> = input
        .events
        .iter()
        .filter_map(|e| Some((e.event_id.to_string(), research_role(e)?)))
        .collect();
    let mut out = Vec::new();
    let mut edge = |e: &EventEnvelope, from: i16, to: i16, label: String, tension: bool| {
        out.push(HandoffDto {
            seq: e.seq,
            bar: event_bar(fx, e),
            from,
            to,
            label,
            detail: (!e.summary.trim().is_empty()).then(|| e.summary.clone()),
            tension,
            event_id: e.event_id.to_string(),
        });
    };
    let mut first_fill = true;
    for e in input.events {
        if let Some(role) = research_role(e) {
            for parent in &e.parent_event_ids {
                if let Some(from) = role_of.get(parent).copied().filter(|r| *r != role) {
                    edge(e, from, role, "Hands over findings".into(), false);
                }
            }
            let out_doc = output(e);
            if out_doc["kind"] == "coordinator" {
                for w in out_doc["work_plan"].as_array().into_iter().flatten() {
                    if let Some(to) = RoleKey::ALL
                        .iter()
                        .find(|r| Some(r.key()) == w["role"].as_str())
                    {
                        edge(e, role, to.index(), "Assigns the research".into(), false);
                    }
                }
            }
            if dissent_severity(e).is_some() {
                edge(
                    e,
                    role,
                    RoleKey::PortfolioPlanner.index(),
                    "Objects to the plan".into(),
                    true,
                );
            }
            continue;
        }
        let planner = RoleKey::PortfolioPlanner.index();
        let monitor = RoleKey::PositionMonitor.index();
        let reviewer = RoleKey::OutcomeReviewer.index();
        match e.event_type {
            EventType::ApprovalRequested => {
                edge(e, planner, YOU, "Asks for your call".into(), false)
            }
            EventType::ApprovalGranted if e.payload["disposition"] == "approved" => {
                edge(e, YOU, GATEWAY, "Send the order".into(), false)
            }
            EventType::ApprovalGranted => edge(e, planner, GATEWAY, "Send the order".into(), false),
            EventType::FillBooked if first_fill => {
                first_fill = false;
                edge(e, GATEWAY, monitor, "Watch the position".into(), false)
            }
            EventType::ExitTriggered => {
                let label = match rule(e) {
                    Some("scale_out") => "Sell the scale-out at target 1".to_string(),
                    Some("final_target") => "Sell the rest at target 2".to_string(),
                    Some("trailing") => "Exit the rest on the trailing stop".to_string(),
                    Some("time_stop") => "Exit at the time limit".to_string(),
                    Some(other) => format!("Exit: {}", other.replace('_', " ")),
                    None => "Exit".to_string(),
                };
                edge(e, monitor, GATEWAY, label, false)
            }
            EventType::FlattenPlanned if is_human(e) => {
                edge(e, YOU, GATEWAY, "Flatten the position".into(), false)
            }
            EventType::PositionClosed => {
                edge(e, GATEWAY, reviewer, "Review the trade".into(), false)
            }
            _ => {}
        }
    }
    let c = cut(f, input);
    out.retain(|h| {
        kept(c, h.bar)
            // A flattened run keeps its flatten handoffs (-2 -> -1 and -1 -> 8).
            || (matches!(c, Some((_, false))) && (h.from == YOU || h.to == RoleKey::OutcomeReviewer.index()))
    });
    out
}

/// The research events of roles 1-4 up to the proposal (fixture runs), or the News analyst and
/// `strategy.selected` events (Market runs). Empty before the proposal.
fn rationale_seqs(input: &RoomInput) -> Vec<i64> {
    let Some(p) = input.proposal else {
        return Vec::new();
    };
    let fixture = !input.fx.role_lines.is_empty();
    let upto = proposed_bar(input, p);
    let mut seqs: Vec<i64> = input
        .events
        .iter()
        .filter(|e| event_bar(input.fx, e) <= upto)
        .filter(|e| {
            let role = research_role(e);
            if fixture {
                role.is_some_and(|r| (1..=4).contains(&r))
            } else {
                role == Some(RoleKey::NewsAnalyst.index())
                    || e.event_type == EventType::StrategySelected
            }
        })
        .map(|e| e.seq)
        .collect();
    seqs.sort_unstable();
    seqs
}

/// The open position's worst case on effective terms (A §4.5); `None` when flat.
fn risk_now(input: &RoomInput) -> Option<RiskNowDto> {
    let p = input.proposal?;
    let held: i64 = input.fills.iter().map(|f| f.qty).sum();
    if held <= 0 {
        return None;
    }
    let avg = avg_entry(input.fills)?;
    let stop = p.exit_policy.protective_stop.trigger;
    let crew_stop = input.extras.crew_stop.unwrap_or(p.stop_trigger);
    let crew_stress = input.extras.crew_stress_exit.unwrap_or(p.stress_exit_price);
    let gap_offset = crew_stop - crew_stress;
    // An overnight position's gap stress does not follow the stop: a tighter stop never shrinks it
    // (same rule as risk::negotiate).
    let gap_price = if p.exit_policy.time_stop_session.is_some() {
        (stop - gap_offset).min(crew_stress)
    } else {
        stop - gap_offset
    };
    let q = Decimal::from(held);
    Some(RiskNowDto {
        held_qty: held,
        avg_entry_price: fmt2(avg),
        protective_stop: fmt2(stop),
        gap_offset: fmt2(gap_offset),
        gap_price: fmt2(gap_price),
        loss_at_stop: fmt2(q * (stop - avg)),
        loss_at_gap: fmt2(q * (gap_price - avg)),
        trailing_exit_close: Some(fmt2(p.exit_policy.trailing_exit.trigger_close_lte)),
        final_target: p
            .exit_policy
            .final_target
            .as_ref()
            .map(|ft| fmt2(ft.trigger_close_gte)),
    })
}

/// The Room projection. Pure: the same input always gives the same output.
pub fn project(input: &RoomInput) -> RoomDto {
    let f = facts(input);
    let lanes = lanes(input, &f);
    RoomDto {
        crew: crew(input, &lanes),
        phases: phases(input, &f),
        votes: votes(input),
        dissents: dissents(input, &f),
        plan: plan(input, &f),
        plan_by_bar: plan_by_bar(input),
        proposal_extras: proposal_extras(input),
        quote: quote(input),
        quote_by_bar: quote_by_bar(input),
        position_by_bar: position_by_bar(input),
        trade: trade(input),
        pnl_by_bar: pnl_by_bar(input),
        market_pnl: pnl_by_bar(input)
            .get(input.clock_bar as usize)
            .cloned()
            .flatten(),
        spend_by_bar: spend_by_bar(input),
        transcript: transcript(input),
        rationale_seqs: rationale_seqs(input),
        thoughts: thoughts(input, &f),
        handoffs: handoffs(input, &f),
        risk_now: risk_now(input),
        lanes,
    }
}

/// Booked executions of the run up to `bar`, oldest first.
pub async fn fills(
    tx: &mut Tx<'_>,
    run: RunId,
    fx: &SessionFixture,
    bar: u32,
) -> Result<Vec<RoomFill>, StorageError> {
    fills_by(tx, run, |at| at_bar(fx, at), bar).await
}

/// The bar of a wall-clock (Market) run at `at`: whole minutes since its clock's session start,
/// clamped to `0..=last_bar`.
pub fn wall_bar(session_start: DateTime<Utc>, last_bar: u32, at: DateTime<Utc>) -> u32 {
    (at - session_start)
        .num_minutes()
        .clamp(0, i64::from(last_bar)) as u32
}

/// [`fills`] with the bar of each execution given by `bar_of`.
pub async fn fills_by(
    tx: &mut Tx<'_>,
    run: RunId,
    bar_of: impl Fn(DateTime<Utc>) -> u32,
    bar: u32,
) -> Result<Vec<RoomFill>, StorageError> {
    let rows: Vec<(String, i64, Decimal, Decimal, DateTime<Utc>)> = sqlx::query_as(
        "SELECT e.side, e.quantity, e.price_usd, e.fee_usd, e.venue_time
           FROM desk.execution e
           JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
          WHERE e.tenant_id = desk.current_tenant() AND i.run_id = $1 AND e.status = 'active'
          ORDER BY e.venue_time, e.received_at, e.broker_execution_id",
    )
    .bind(run.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(side, qty, price, fee, at)| RoomFill {
            bar: bar_of(at),
            qty: if side == "sell" { -qty } else { qty },
            price,
            fee,
        })
        .filter(|f| f.bar <= bar)
        .collect())
}

/// `(attempt, role, reported, estimated, tool charges)` of a final attempt.
type AttemptRow = (Uuid, String, Option<Decimal>, Option<Decimal>, Decimal);

/// Final model attempts of the run with their charges.
pub async fn attempts(tx: &mut Tx<'_>, run: RunId) -> Result<Vec<RoomAttempt>, StorageError> {
    let rows: Vec<AttemptRow> = sqlx::query_as(
        "SELECT attempt_id, role, reported_cost_usd, estimated_cost_usd, tool_charges_usd
           FROM desk.usage_attempt
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND finality = 'final'
          ORDER BY attempt_id",
    )
    .bind(run.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(attempt_id, role, reported, estimated, tools)| {
            crate::usage::charge(reported, estimated, tools).map(|cost| RoomAttempt {
                attempt_id,
                role,
                cost,
            })
        })
        .collect())
}
