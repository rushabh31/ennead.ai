/**
 * Run snapshots shaped exactly as the real server sends them for the earnings fixture: the golden room projections of
 * contracts/test-vectors/room.json at bars 10, 12, 20 and 23, the tape rows of contracts/test-vectors/earnings-session.json
 * with the event type the server stores for each, and the events that have no tape row (the request for approval and
 * your approval). There is no Target 2, one dissent, no plan revision event, and the time stop is bar 23 (10:23).
 *
 * `realSnapshot(bar, served)` takes the snapshot the mock served (for the run, decision, role states and bars the vector
 * does not pin) and replaces everything the real server projects. Nothing here comes from the mock's own story.
 */
import room from '../../../../../contracts/test-vectors/room.json';
import session from '../../../../../contracts/test-vectors/earnings-session.json';

type Row = [bar: number, role: number, kind: string, title: string, detail: string, qty: number, price: string];
type Raw = Record<string, any>;

export const REAL_BARS = [10, 12, 20, 23] as const;
export type RealBar = (typeof REAL_BARS)[number];

const TAPE = session.expected_tape as unknown as Row[];

/** The event type of each tape row (the contract: role -> type in enums.rs, gateway templates in the vector). */
export const TAPE_TYPES: Record<string, string> = {
  'Snapshot pinned': 'snapshot.pinned',
  'Release verified': 'evidence.verified',
  'Spread checked': 'features.checked',
  'Downside estimated': 'payoff.estimated',
  'Strategy selected': 'strategy.selected',
  'Gap risk challenged': 'stress.tested',
  'Plan v1 proposed': 'proposal.created',
  'Entry submitted': 'order.acknowledged',
  'Entry partially filled': 'fill.booked',
  'Entry completed': 'fill.booked',
  'Position under watch': 'position.reviewed',
  'Target 1 reached': 'exit.triggered',
  'Target 1 filled': 'fill.booked',
  'Stop triggered': 'exit.triggered',
  'Position closed': 'fill.booked',
  'Receipt reconciled': 'receipt.published',
};
const ROLE_KEYS = ['coordinator', 'news_analyst', 'technical_analyst', 'quant_researcher', 'strategy_selector', 'challenger', 'portfolio_planner', 'position_monitor', 'outcome_reviewer'];
const RULES: Record<string, string> = { 'Target 1 reached': 'scale_out', 'Stop triggered': 'trailing' };
const MINUTE = 60_000;
const START = Date.parse('2026-11-20T15:00:00Z');
const at = (bar: number) => new Date(START + bar * MINUTE).toISOString().replace('.000', '');

const vector = (bar: number): Raw => (room.snapshots as Raw[]).find((s) => s.bar === bar)!;
/** the plan as the vector pins it, by the bar it was asserted at (the bar-23 snapshot asserts bars 9, 10, 12 and 20) */
const PLANS = (vector(23).plan_by_bar_partial ?? {}) as Record<string, Raw | null>;
const planKeys = [10, 12, 20];
const planAtBar = (k: number): Raw | null => {
  const key = [...planKeys].reverse().find((x) => x <= k);
  return key === undefined ? null : structuredClone(PLANS[String(key)]);
};
/** the invalidations the vector lists at bar 10 and 20 (the plan at bar 12 carries the bar-10 list) */
const withInvalidations = (plan: Raw, k: number): Raw => ({ ...plan, invalidations: plan.invalidations ?? planAtBar(k < 20 ? 10 : 20)!.invalidations });

const FILLS = TAPE.filter((r) => r[5] !== 0).map(([bar, , , , , qty, price]) => ({ bar, qty, price }));
const heldAt = (k: number) => FILLS.filter((f) => f.bar <= k).reduce((n, f) => n + f.qty, 0);
/** average price of the shares bought by bar `k`: 16 at 50.00, then 24 at 50.05 */
const avgAt = (k: number): string | null => (FILLS.some((f) => f.bar <= k && f.qty > 0) ? (k < 13 ? '50.00' : '50.03') : null);

const cents = (v: string) => Math.round(Number(v) * 100);
const fmt2 = (c: number) => (c / 100).toFixed(2);
const quoteAt = (k: number, bars: Raw[]) => {
  const change = cents(bars[k]!.close) - cents('49.65');
  return { last: bars[k]!.close, change: fmt2(change), change_pct: ((change / cents('49.65')) * 100).toFixed(2) };
};

interface Seg {
  start_bar: number;
  end_bar: number | null;
  kind: string;
}
const pushSeg = (segs: Seg[], start: number, end: number | null, kind: string) => {
  const last = segs.at(-1);
  if (last && last.kind === kind && last.end_bar !== null && last.end_bar >= start) last.end_bar = end === null ? null : Math.max(last.end_bar, end);
  else segs.push({ start_bar: start, end_bar: end, kind });
};

/** the events of the run up to `bar`, in trace order: the tape rows, then the request for approval and your answer at bar 10 */
export function realEvents(bar: number, served: Raw): Raw[] {
  const out: Raw[] = [];
  const base = (seq: number, type: string, producer: string, at_bar: number, summary: string) => ({
    schema_version: 1, event_id: `00000000-0000-4000-8000-${String(70000 + seq).padStart(12, '0')}`, type, seq,
    tenant_id: served.run.tenant_id ?? '00000000-0000-4000-8000-000000000001', account_id: served.run.account_id, run_id: served.run.run_id,
    environment: 'paper', parent_event_ids: [], correlation_id: served.run.run_id, producer, occurred_at: at(at_bar), recorded_at: at(at_bar),
    evidence_refs: [], summary, payload: {} as Raw, tape: false,
  });
  let seq = 0;
  for (const [b, role, kind, title, detail, qty, price] of TAPE) {
    if (b > bar) continue;
    const type = TAPE_TYPES[title]!;
    out.push({
      ...base(++seq, type, role < 0 ? 'paper.gateway' : 'research.' + ROLE_KEYS[role], b, title),
      payload: RULES[title] ? { rule: RULES[title] } : {},
      tape: true,
      display: { bar: b, role, kind, title, detail, qty, price },
    });
    if (title === 'Plan v1 proposed') {
      out.push({ ...base(++seq, 'approval.requested', 'research.portfolio_planner', 10, 'Approval requested') });
      if (bar >= 11) out.push({ ...base(++seq, 'approval.granted', 'account.admission', 10, 'Approved'), payload: { disposition: 'approved' } });
    }
  }
  return out;
}

/** the transcript the server projects from those events: the new kinds, and your rows */
export function realTranscript(events: Raw[]): Raw[] {
  const rows: Raw[] = [];
  for (const e of events) {
    const row = (role: number, kind: string, title: string, detail: string, bar = e.display?.bar ?? 10, qty = 0, price = '0') => ({
      seq: e.seq, event_id: e.event_id, bar, role, kind, title, detail, qty, price,
    });
    if (e.type === 'approval.requested') rows.push(row(6, 'Asked', 'Approval requested', 'Asked you to approve buying 40 KITE at up to $50.05, or decline.'));
    else if (e.type === 'approval.granted') rows.push(row(-2, 'Answered', 'Approved the paper order', 'You approved buying 40 KITE at up to $50.05.'));
    else if (e.display) {
      const d = e.display;
      const kind = e.type === 'stress.tested' ? 'Dissent' : e.type === 'proposal.created' ? 'Plan' : d.kind;
      rows.push({ ...row(d.role, kind, d.title, d.detail, d.bar, d.qty, d.price) });
    }
  }
  // stable: rows of one bar keep the trace order
  return rows.map((r, i) => [i, r] as const).sort(([i, a], [j, b]) => a.bar - b.bar || i - j).map(([, r]) => r);
}

function realLanes(events: Raw[], status: string, bar: number): Raw[] {
  const ended = status === 'Closed';
  const lanes: Raw[] = ROLE_KEYS.map((_, i) => {
    const segs: Seg[] = [];
    for (const e of events) if (e.display?.role === i) pushSeg(segs, e.display.bar, e.display.bar + 1, 'think');
    const end = Math.max(-1, ...segs.map((s) => s.end_bar ?? -1));
    const once = i >= 1 && i <= 4;
    return { role: i, name: ['Coordinator', 'News analyst', 'Technical analyst', 'Quant researcher', 'Strategy selector', 'Challenger', 'Portfolio planner', 'Position monitor', 'Outcome reviewer'][i], segs, done_bar: (ended || once) && end >= 0 ? end : null };
  });
  const gateway: Seg[] = [];
  for (const e of events) if (e.display?.role === -1) pushSeg(gateway, e.display.bar, e.display.bar + 1, 'tool');
  lanes.push({ role: -1, name: 'Paper gateway', segs: gateway, done_bar: ended ? Math.max(...gateway.map((s) => s.end_bar!)) : null });
  const you: Seg[] = [];
  if (events.some((e) => e.type === 'approval.requested')) {
    if (events.some((e) => e.type === 'approval.granted')) pushSeg(you, 10, 11, 'answer');
    else pushSeg(you, 10, null, 'wait');
  }
  lanes.push({ role: -2, name: 'You', segs: you, done_bar: ended ? 11 : null });
  void bar;
  return lanes;
}

/** The snapshot of the earnings run at `bar`, as the real server sends it. */
export function realSnapshot(bar: RealBar, served: Raw): Raw {
  const v = vector(bar);
  const events = realEvents(bar, served);
  const transcript = realTranscript(events);
  const bars = served.bars as Raw[];
  const revisions = (n: number) => [
    { revision: 1, bar: 10, text: 'Plan v1: buy up to 40 shares at a $50.05 limit. Stop $49.50. Sell 25 at $50.75, then exit the rest on a close at or below $50.60 after that sale. Out by 10:23 ET.' },
    ...(n >= 2
      ? [{ revision: 2, bar: 19, text: 'Plan v2: the scale-out armed the trailing exit. The last 15 shares exit on a close at or below $50.60, +$8.55 against the entry. The broker stop stays at $49.50.' }]
      : []),
  ];
  /** `plan` as it stood with the clock at bar `k`: null before the proposal and after the clock */
  const planAt = (k: number): Raw | null => {
    if (k < 10 || k > bar) return null;
    const p = withInvalidations(planAtBar(k)!, k);
    return { ...p, time_limit_bar: 23, time_limit_label: '10:23 ET', revisions: revisions(p.revision) };
  };
  const plan = planAt(bar)!;
  const planByBar = bars.map((_, k) => planAt(k));
  const held = heldAt(bar);
  const bought = FILLS.filter((f) => f.bar <= bar && f.qty > 0).reduce((n, f) => n + f.qty, 0);
  const vote10 = vector(10).votes;
  const status: string = v.status;
  const run = { ...served.run, status, shares_held: held };
  const decision = {
    ...served.decision,
    status: bar >= 11 ? 'approved' : 'pending_approval',
    proposal: { ...served.decision.proposal, runner_up: { strategy_version: 'range-breakout@2', instrument_id: 'SYN:ORLN', score_bp: '6.00' } },
  };
  delete (decision.proposal as Raw).rationale;
  decision.proposal.exit_policy = { ...decision.proposal.exit_policy, time_stop_bar: 23 };
  return {
    ...served,
    run,
    clock: { ...served.clock, bar, now: at(bar), awaiting: bar === 10 ? 'approval' : null, terminal: status === 'Closed', paused: true },
    events,
    last_seq: events.length,
    decision,
    waiting_for: status === 'Closed' ? 'Nothing' : bar === 10 ? 'You' : 'Evidence',
    // the projection (every field below is the server's, from room.json)
    // the vector asserts all nine at bar 10 and the listed ones after; the planner has no work left once it proposed
    crew: (vector(10).crew as Raw[]).map((c) => ({ ...c, ...(bar > 10 && c.role === 6 ? { state: 'idle' } : {}), ...((v.crew_partial as Raw[] | undefined)?.find((x) => x.role === c.role) ?? {}) })),
    lanes: realLanes(events, status, bar),
    phases: [...vector(bar).phases.map((p: Raw) => ({ ...p, started: true })), ...(vector(bar).phases_planned ?? [])],
    votes: vote10,
    dissents: vector(10).dissents.map((d: Raw) => ({ ...d, topic: 'gap risk' })),
    plan,
    plan_by_bar: planByBar,
    proposal_extras: vector(10).proposal_extras,
    quote: v.quote,
    quote_by_bar: bars.map((_, k) => (k <= bar ? quoteAt(k, bars) : null)),
    position_by_bar: bars.map((_, k) => (k <= bar ? { shares: heldAt(k), avg_entry_price: avgAt(k) } : null)),
    trade: bought ? { entry_avg_price: avgAt(bar), entry_qty: bar === 12 ? 16 : 40 } : null,
    market_pnl: v.market_pnl,
    pnl_by_bar: v.pnl_by_bar,
    spend_by_bar: v.spend_by_bar,
    transcript,
    position: v.position
      ? { held_qty: v.position.held_qty, confirmed_protective_qty: bar === 12 ? 0 : v.position.held_qty, desired_protective_qty: v.position.held_qty, uncovered_qty: bar === 12 ? v.position.held_qty : 0, avg_entry_price: v.position.avg_entry_price }
      : null,
  };
}
