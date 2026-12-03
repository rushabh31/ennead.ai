/**
 * The Agent Room's one adapter over the run snapshot. Every component reads `RoomData` and the pure `tradeAt` derivation;
 * nothing else touches the wire shapes. It accepts the generated contract (`Schemas['RunSnapshot']`) and the server's
 * projection with its optional extras (`RoomSnapshot`, api/types.ts), and tolerates a snapshot with no projection at all.
 *
 * No price, money or quantity arithmetic happens here: the shares held at a bar come from `position_by_bar[]`, the bought
 * quantity and entry average from `trade`, both sent by the server.
 */
import type { Schemas } from '../api/client';
import type { ProposalExtras, RoomSnapshot } from '../api/types';
import { EVENT, EXIT_RULE, ruleOf } from './events';
import { isTerminal, tapeRows } from './model';

type Envelope = Schemas['RunSnapshot']['events'][number];
type Raw = Record<string, any>;

export const ROLE_NAMES = [
  'Coordinator',
  'News analyst',
  'Technical analyst',
  'Quant researcher',
  'Strategy selector',
  'Challenger',
  'Portfolio planner',
  'Position monitor',
  'Outcome reviewer',
] as const;
export const SHORT_ROLE = [
  'Coordinator',
  'News',
  'Technical',
  'Quant',
  'Selector',
  'Challenger',
  'Planner',
  'Monitor',
  'Reviewer',
] as const;

export const gatewayName = (live: boolean) => (live ? 'Broker gateway' : 'Paper gateway');
export const actorOf = (role: number, live: boolean): string =>
  role === -1 ? gatewayName(live) : role === -2 ? 'You' : (ROLE_NAMES[role] ?? 'Agent');

/** the last bar index of the one-minute session the chart can show */
export const LAST = 23;

export interface Ev {
  /**
   * stable id of a transcript row: its event's sequence. A second row of the same event (a decline is one event with
   * a "You declined" row and the gateway's "Proposal declined" row) gets `seq.1`, `seq.2`.
   */
  id: number;
  seq: number;
  bar: number;
  role: number;
  kind: string;
  title: string;
  detail: string;
  /** signed share delta of a fill, else 0 */
  qty: number;
  price: string;
  /** overlay group used for hover linking: derived from the event type (the server sends no hint) */
  ov: string | null;
  type: string;
  envelope: Envelope;
}
export interface LaneSeg {
  start: number;
  end: number;
  kind: 'think' | 'tool' | 'wait' | 'answer';
}
export interface Lane {
  role: number;
  /** the short label of the timeline gutter ("News", "Gateway") */
  name: string;
  /** the server's lane name ("News analyst", "Paper gateway") */
  full: string;
  segs: LaneSeg[];
  done: number;
}
export interface Phase {
  start: number;
  end: number;
  name: string;
  /** false = planned, not reached yet (a disabled button) */
  started: boolean;
}
export interface Level {
  kind: string;
  price: string;
  qty: number | null;
  pnl: string | null;
  /** first bar the level is on the plan */
  from: number;
}
export interface PlanRevision {
  bar: number;
  version: number;
  text: string;
}
export interface PlanData {
  revision: number;
  levels: Level[];
  revisions: PlanRevision[];
  invalidations: string[];
  /** the bar the plan's time limit falls on, when the server names one */
  timeLimitBar: number | null;
}
export interface DissentData {
  role: number;
  severity: 'Low' | 'Medium' | 'High';
  bar: number;
  onPlan: string | null;
  claim: string;
  /** one clause of the objection for the vote line, when the server sends it */
  summary: string | null;
  answer: string | null;
}
export interface QuoteData {
  last: string;
  change: string;
  pct: string;
}
export interface PositionData {
  held: number;
  confirmed: number;
  uncovered: number;
  avg: string | null;
}
/** `rationale` falls back to the selector's event detail when the server does not send it */
export interface Proposal extends ProposalExtras {
  quantity: number;
  symbol: string;
  limit_price: string;
  stop_trigger: string;
  planned_loss: string;
  stress_exit_price: string;
  strategy_version: string;
  score_bp: string;
  decided_at: string;
  expires_at: string;
  account_id: string;
  environment: 'paper' | 'live';
}
export interface Review {
  cash_reservation: string;
  planned_loss_allowance: string;
  stop_trigger: string;
  modeled_gap_loss: string;
  expected_model_cost: string;
  mandate_name: string;
}

export interface RoomData {
  snap: Schemas['RunSnapshot'];
  /** the chosen strategy's name (`proposal_extras.chosen.name`, else from the proposal's version), null without one */
  strategyName: string | null;
  /** bar of the `strategy.selected` row, null before it */
  strategyBar: number | null;
  /** the cause of each exit intent (`payload.intent_id`) from `exit.triggered` / `position.reviewed` (agent_exit), tape or not */
  exitCauses: Map<string, { cause: ExitCause; requestBar: number }>;
  /**
   * A Market run (wall clock, real quotes): no fixture, no replay of a fixed session. Every bar number in `RoomData` is a
   * position in `bars` (0 = the first bar the snapshot sends); the server numbers wall-clock bars by the minute of the
   * session, so `normalize` re-bases them. Fixture runs start at bar 0, so nothing moves for them.
   */
  market: boolean;
  /** the clock follows the wall: it cannot be paused, sped up or scrubbed */
  wall: boolean;
  /** "HH:MM" (New York) of a bar position: `clock.session_start` + the bar's session minute */
  label: (bar: number) => string;
  /** slots across the chart: the fixture's 32, more when a Market run has more bars */
  slots: number;
  /** server wall time minus this tab's clock at the read, for countdowns; 0 when the server says nothing about it */
  skewMs: number;
  /** wall-clock expiry of a Market decision (`market.decision_expires_at`, else the decision's), null otherwise */
  decisionExpiresAt: string | null;
  /** the Market run's data line (`market.data_label`) and whether the newest quote would refuse a new entry */
  dataLabel: string | null;
  quoteBlocksEntry: boolean;
  /** the newest quote is IEX (indicative, one exchange) */
  quoteIndicative: boolean;
  runId: string;
  displayId: string;
  live: boolean;
  status: string;
  symbol: string;
  bars: { open: string; high: string; low: string; close: string }[];
  events: Ev[];
  lanes: Lane[];
  phases: Phase[];
  votes: { role: number; stance: string }[];
  dissents: DissentData[];
  plan: PlanData | null;
  /** the plan as it stood at each bar: null before the proposal and after the clock */
  planByBar: (PlanData | null)[];
  quote: QuoteData | null;
  quoteByBar: (QuoteData | null)[];
  positionByBar: ({ shares: number; avg: string | null } | null)[];
  /** the trade's entry (bought quantity and average), also once flat */
  entry: { qty: number; avg: string } | null;
  pnlByBar: (string | null)[];
  spendByBar: (string | null)[];
  marketPnl: string | null;
  position: PositionData | null;
  expectedCost: string | null;
  decision: Schemas['Decision'] | null;
  proposal: Proposal | null;
  review: Review | null;
  /** bar the proposal was made (decision time on the run clock), else null */
  decisionBar: number | null;
  clock: Schemas['RunClock'];
  /** last bar the run has reached (server clock, or the last event once the run ended) */
  rank: number;
  ended: boolean;
  auto: boolean;
  pending: boolean;
  roleStates: Schemas['RoleState'][];
  waitingFor: string;
}

const money = (v: unknown): string | null => (typeof v === 'string' ? v : null);
const versionOf = (v: unknown): number =>
  typeof v === 'number' ? v : Number(String(v ?? '1').replace(/\D/g, '')) || 1;

const quoteOf = (q: Raw | null | undefined): QuoteData | null =>
  q && typeof q.last === 'string'
    ? {
        last: q.last,
        change: String(q.change ?? '0.00'),
        pct: String(q.change_pct ?? '0.00'),
      }
    : null;

/** minutes after the session start: the bar a timestamp falls on */
export const barOf = (at: string, sessionStart: string): number =>
  Math.round((Date.parse(at) - Date.parse(sessionStart)) / 60_000);

const ET_CLOCK = new Intl.DateTimeFormat('en-US', { hour: '2-digit', minute: '2-digit', hourCycle: 'h23', timeZone: 'America/New_York' });
/** "HH:MM" in New York of `sessionStart` + `minute` minutes (fixtures: 15:00Z + bar = "10:MM"). Time only, no money. */
export function minuteLabel(sessionStart: string, minute: number): string {
  const at = Date.parse(sessionStart) + minute * 60_000;
  return Number.isFinite(at) ? ET_CLOCK.format(new Date(at)) : clockLabel(minute);
}

/**
 * Bar positions of a snapshot. `bars[i].bar` is the session minute of bar i (fixtures: i). A minute maps to the last bar
 * at or before it (wall-clock bars can be sparse); a minute after the last bar extends past it one slot per minute
 * (planned phases, the time limit). With no bar yet, positions count from `base`.
 */
export function barIndex(minutes: readonly number[], base: number) {
  const lastIdx = minutes.length - 1;
  const posOf = (m: number): number => {
    if (lastIdx < 0) return Math.max(0, m - base);
    if (m >= minutes[lastIdx]!) return lastIdx + (m - minutes[lastIdx]!);
    let lo = 0;
    let hi = lastIdx;
    let at = 0;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      if (minutes[mid]! <= m) {
        at = mid;
        lo = mid + 1;
      } else hi = mid - 1;
    }
    return at;
  };
  const minuteOf = (pos: number): number =>
    lastIdx < 0 ? base + pos : pos <= lastIdx ? minutes[Math.max(0, pos)]! : minutes[lastIdx]! + (pos - lastIdx);
  return { posOf, minuteOf };
}

/** slots of the chart for a number of bars: the fixture's 32 (24 candles and room for the plan), more for a long run */
export const slotsFor = (bars: number): number => Math.max(32, bars + 8);

/** "event-continuation@3" as "Event continuation v3" */
export function strategyLabel(version: string | null | undefined): string {
  if (!version) return '';
  const [name = '', rev] = version.split('@');
  const words = name.replace(/[-_]/g, ' ');
  return words.charAt(0).toUpperCase() + words.slice(1) + (rev ? ' v' + rev : '');
}

/** The short lane label of the gutter: the server names lanes in full ("News analyst", "Paper gateway", "You"). */
const shortLane = (role: number, full: string): string =>
  role === -1 ? 'Gateway' : role === -2 ? 'You' : (SHORT_ROLE[role] ?? full);

/** The most recent dissent at or before `upTo` (the server sends them oldest first; a tie goes to the later one). */
export function latestDissent<T extends { bar: number }>(list: readonly T[] | null | undefined, upTo = Infinity): T | undefined {
  let best: T | undefined;
  for (const x of list ?? []) if (x.bar <= upTo && (!best || x.bar >= best.bar)) best = x;
  return best;
}

function planOf(raw: Raw, fallbackFrom: number, at: (bar: unknown) => number = Number): PlanData {
  const revisions: PlanRevision[] = ((raw.revisions ?? []) as Raw[]).map((r) => ({
    bar: at(r.bar),
    version: versionOf(r.version ?? r.revision),
    text: String(r.text ?? ''),
  }));
  const raisedBar = revisions.filter((r) => r.version > 1).at(-1)?.bar ?? 0;
  return {
    revision: versionOf(raw.revision),
    levels: ((raw.levels ?? []) as Raw[]).map((l) => ({
      kind: String(l.kind),
      price: String(l.price),
      qty: typeof l.qty === 'number' ? l.qty : null,
      pnl: money(l.pnl),
      from: typeof l.from_bar === 'number' ? at(l.from_bar) : l.kind === 'stop_raised' ? raisedBar : fallbackFrom,
    })),
    revisions,
    invalidations: ((raw.invalidations ?? []) as unknown[]).map(String),
    timeLimitBar: typeof raw.time_limit_bar === 'number' ? at(raw.time_limit_bar) : null,
  };
}

export function normalize(snapshot: Schemas['RunSnapshot'] | RoomSnapshot): RoomData {
  const s = snapshot as unknown as Raw;
  const run = s.run as Schemas['Run'];
  const clock = s.clock as Schemas['RunClock'];
  const live = run.environment === 'live';
  const decision = (s.decision ?? null) as Schemas['Decision'] | null;
  // the strategy card's text is not in the digest-bound proposal: the server sends it at the snapshot root
  const extras = (s.proposal_extras ?? null) as { rationale?: string; runner_up_note?: string; chosen?: { name?: string } | null } | null;
  const rawProposal = (decision?.proposal ?? null) as Raw | null;
  const proposal = (rawProposal
    ? {
        ...rawProposal,
        rationale: extras?.rationale ?? null,
        runner_up: rawProposal.runner_up ? { ...rawProposal.runner_up, note: extras?.runner_up_note ?? null } : null,
      }
    : null) as unknown as Proposal | null;
  const review = (decision?.review ?? null) as unknown as Review | null;
  const mv = (s.market ?? null) as Raw | null;
  const marketRun = run.run_source === 'market' || s.run_source === 'market';
  // A Market snapshot carries every minute since the open (0..clock.bar); the room shows the run from its first minute
  // (where its Research phase starts), so a run started in the afternoon is not squeezed against the right edge.
  // The per-bar series run parallel to `bars` and are cut the same way.
  const allBars = (s.bars ?? []) as Raw[];
  const runStart = marketRun ? firstMinute(s) : null;
  const drop = runStart === null ? 0 : Math.max(0, Math.min(allBars.findIndex((b) => Number(b.bar) >= runStart), allBars.length - 1));
  const cut = <T,>(list: T[] | undefined): T[] => (list ?? []).slice(drop < 0 ? 0 : drop);
  const rawBars = cut(allBars);
  const bars = rawBars.map((b) => ({
    open: String(b.open),
    high: String(b.high),
    low: String(b.low),
    close: String(b.close),
  }));
  const market = marketRun;
  const wall = clock.clock_kind === 'wall' || market;
  // bar numbers -> positions in `bars` (identity for a fixture)
  const { posOf, minuteOf } = barIndex(
    rawBars.map((b, i) => (typeof b.bar === 'number' ? b.bar : i)),
    wall ? clock.bar : 0,
  );
  const at = (b: unknown): number => posOf(Number(b));
  const label = (pos: number) => minuteLabel(clock.session_start, minuteOf(pos));

  const decisionBar = proposal?.decided_at ? posOf(barOf(proposal.decided_at, clock.session_start)) : null;
  const plan: PlanData | null = s.plan ? planOf(s.plan as Raw, decisionBar ?? 0, at) : null;
  const planByBar = cut((s.plan_by_bar ?? []) as (Raw | null)[]).map((p) => (p ? planOf(p, decisionBar ?? 0, at) : null));

  // the rows are the server's transcript (new kinds and You rows included); the stored event behind a row gives its
  // type and the developer envelope. A row seen only on the stream still has its event.
  const stored = new Map((s.events as Envelope[]).map((e) => [e.seq, e]));
  const perSeq = new Map<number, number>();
  const rawEvents = tapeRows(s as { events: Envelope[]; transcript?: Schemas['RunSnapshot']['transcript'] }).map((r): Ev => {
    const env =
      stored.get(r.seq) ??
      ({ seq: r.seq, event_id: r.event_id, type: '', evidence_refs: [], tape: true } as unknown as Envelope);
    const n = perSeq.get(r.seq) ?? 0;
    perSeq.set(r.seq, n + 1);
    return {
      id: n === 0 ? r.seq : Number(`${r.seq}.${n}`),
      seq: r.seq,
      bar: at(r.bar),
      role: r.role,
      kind: r.kind,
      title: r.title,
      detail: r.detail,
      qty: r.qty,
      price: r.price,
      ov: null,
      type: env.type,
      envelope: env,
    };
  });

  const last = Math.max(bars.length - 1, 0);
  const ended = isTerminal(run.status);
  const positionByBar = cut((s.position_by_bar ?? []) as (Raw | null)[]).map((p) =>
    p ? { shares: Number(p.shares), avg: money(p.avg_entry_price) } : null,
  );
  // the hover group of each row follows from its event type (no hint is sent): the plan, its revision, the entry, a
  // scale-out, the exit, your call
  const v2Bar = plan?.revisions.find((r) => r.version > 1)?.bar ?? null;
  const events = rawEvents.map((e) => ({ ...e, ov: overlayOf(e, v2Bar, positionByBar) }));
  const rank = Math.min(ended && events.length ? events[events.length - 1]!.bar : at(clock.bar), last);
  const position = s.position
    ? ({
        held: Number(s.position.held_qty ?? 0),
        confirmed: Number(s.position.confirmed_protective_qty ?? 0),
        uncovered: Number(s.position.uncovered_qty ?? 0),
        avg: money(s.position.avg_entry_price),
      } as PositionData)
    : null;

  const lanes: Lane[] = ((s.lanes ?? []) as Raw[]).map((l) => ({
    role: l.role,
    name: shortLane(l.role, String(l.name)),
    full: String(l.name),
    // an open segment or lane has no end yet (Infinity: never reached, whatever the bar count)
    segs: ((l.segs ?? []) as Raw[]).map((g) => ({
      start: at(g.start_bar),
      end: g.end_bar == null ? Infinity : at(g.end_bar),
      kind: g.kind,
    })),
    done: l.done_bar == null ? Infinity : at(l.done_bar),
  }));
  // the current phase has no end yet: it runs to the bar the run has reached
  // a planned phase with no bars (before the proposal) cannot be placed on the timeline and is left out
  const phases: Phase[] = ((s.phases ?? []) as Raw[]).flatMap((p): Phase[] => {
    const started = p.started !== false;
    if (typeof p.start_bar !== 'number' || (!started && typeof p.end_bar !== 'number')) return [];
    const start = at(p.start_bar);
    return [
      {
        start,
        end: typeof p.end_bar === 'number' ? Math.max(start + 1, at(p.end_bar)) : Math.max(start + 1, rank + 1),
        name: String(p.name),
        started,
      },
    ];
  });
  const dissents: DissentData[] = ((s.dissents ?? []) as Raw[]).map((d) => ({
    role: d.role,
    severity: d.severity,
    bar: at(d.bar),
    onPlan: d.on_plan ?? null,
    claim: String(d.claim),
    summary: typeof d.summary === 'string' && d.summary.trim() ? d.summary.trim() : null,
    answer: d.answer ?? null,
  }));

  return {
    snap: s as Schemas['RunSnapshot'],
    strategyName: extras?.chosen?.name || strategyLabel(proposal?.strategy_version) || null,
    strategyBar: events.find((e) => e.type === EVENT.strategySelected)?.bar ?? null,
    exitCauses: exitCausesOf(s.events as Envelope[], (t) => posOf(barOf(t, clock.session_start))),
    market,
    wall,
    label,
    slots: slotsFor(bars.length),
    skewMs: skewOf(s, mv),
    decisionExpiresAt: market ? ((mv?.decision_expires_at as string | null | undefined) ?? decision?.expires_at ?? null) : null,
    dataLabel: typeof mv?.data_label === 'string' ? mv.data_label : null,
    quoteBlocksEntry: mv?.quote?.blocks_entry === true,
    quoteIndicative: mv?.quote?.indicative === true,
    runId: run.run_id,
    displayId: run.display_id,
    live,
    status: run.status,
    symbol: String(s.instrument?.symbol ?? run.market_symbol ?? 'KITE'),
    bars,
    events,
    lanes,
    phases,
    votes: ((s.votes ?? []) as Raw[]).map((v) => ({
      role: v.role,
      stance: String(v.stance),
    })),
    dissents,
    plan,
    planByBar,
    quote: quoteOf(s.quote),
    quoteByBar: cut((s.quote_by_bar ?? []) as Raw[]).map(quoteOf),
    positionByBar,
    entry: s.trade ? { qty: Number(s.trade.entry_qty), avg: String(s.trade.entry_avg_price) } : null,
    pnlByBar: cut((s.pnl_by_bar ?? []) as unknown[]).map(money),
    spendByBar: cut((s.spend_by_bar ?? []) as unknown[]).map(money),
    marketPnl: money(s.market_pnl),
    position,
    expectedCost: review?.expected_model_cost ?? null,
    decision,
    proposal,
    review,
    decisionBar,
    // the run clock with its bar as a position in `bars` (the raw clock stays on `snap.clock`)
    clock: { ...clock, bar: at(clock.bar) },
    rank,
    ended,
    auto: decision?.status === 'auto_authorized' || decision?.authority === 'mandate_authorized',
    pending: run.status === 'Review ready' && decision?.status === 'pending_approval',
    roleStates: (s.role_states ?? []) as Schemas['RoleState'][],
    waitingFor: String(s.waiting_for ?? 'Evidence'),
  };
}

/** The session minute a Market run starts at: its Research phase, else its first transcript row, else the clock. */
function firstMinute(s: Raw): number {
  const research = ((s.phases ?? []) as Raw[]).find((p) => typeof p.start_bar === 'number');
  if (research) return research.start_bar as number;
  const rows = (s.transcript ?? []) as Raw[];
  if (rows.length) return Math.min(...rows.map((r) => Number(r.bar)));
  return Number(s.clock?.bar ?? 0);
}

/**
 * Server time minus this tab's time. `as_of` when the server sends it; else from a Market decision's
 * `decision_seconds_left` against its `decision_expires_at` (whole seconds: good to about a second); else 0.
 */
function skewOf(s: Raw, mv: Raw | null): number {
  if (typeof s.as_of === 'string' && Number.isFinite(Date.parse(s.as_of))) return Date.parse(s.as_of) - Date.now();
  const at = typeof mv?.decision_expires_at === 'string' ? Date.parse(mv.decision_expires_at) : NaN;
  if (Number.isFinite(at) && typeof mv?.decision_seconds_left === 'number') return at - mv.decision_seconds_left * 1000 - Date.now();
  return 0;
}

const intentOf = (e: { payload?: unknown }): string | null => {
  const id = (e.payload as { intent_id?: unknown } | undefined)?.intent_id;
  return typeof id === 'string' && id ? id : null;
};
const RULE_CAUSES: ReadonlySet<string> = new Set<ExitCause>(['scale_out', 'final_target', 'trailing', 'time_stop', 'session_close', 'stop_breached']);

/** intent -> cause from every stored envelope (tape and non-tape); an unknown exit rule is a stop */
function exitCausesOf(events: readonly Envelope[], barAt: (at: string) => number): RoomData['exitCauses'] {
  const out: RoomData['exitCauses'] = new Map();
  for (const e of events) {
    const intent = intentOf(e);
    const rule = ruleOf(e);
    if (!intent) continue;
    let cause: ExitCause;
    if (e.type === EVENT.exitTriggered) cause = rule && RULE_CAUSES.has(rule) ? (rule as ExitCause) : 'stop';
    else if (e.type === EVENT.positionReviewed && rule === EXIT_RULE.agentExit) cause = 'agent_exit';
    else continue;
    out.set(intent, { cause, requestBar: barAt(e.occurred_at) });
  }
  return out;
}

/** The hover group of a row, from its event type alone. */
function overlayOf(e: Ev, v2Bar: number | null, positionByBar: ({ shares: number } | null)[]): string | null {
  const inV2 = v2Bar !== null && e.bar >= v2Bar;
  switch (e.type) {
    case EVENT.proposalCreated:
    case EVENT.stressTested:
      return inV2 ? 'v2' : 'plan';
    case EVENT.positionReviewed:
      return inV2 ? 'v2' : null;
    case EVENT.approvalRequested:
    case EVENT.approvalGranted:
    case EVENT.approvalDeclined:
      return 'q';
    case EVENT.orderAcknowledged:
    case EVENT.orderCancelRequested:
    case EVENT.orderCanceled:
      return 'entry';
    case EVENT.flattenPlanned:
      return 'exit';
    case EVENT.exitTriggered:
      return ruleOf(e.envelope) === EXIT_RULE.scaleOut ? 't1' : 'exit';
    case EVENT.fillBooked:
      // a sell that leaves the account flat is the exit; any other sell is the scale-out
      return e.qty > 0 ? 'entry' : positionByBar[e.bar]?.shares === 0 ? 'exit' : 't1';
    default:
      return null;
  }
}

/** the bar the viewer has reached: the server clock, or the replay position */
export const knownBar = (d: RoomData, replay: number | null): number => (replay !== null ? replay : d.rank);

/** why a sell happened: the `exit.triggered` rule or the monitor's `agent_exit`, else inferred */
export type ExitCause =
  | 'scale_out'
  | 'final_target'
  | 'trailing'
  | 'time_stop'
  | 'session_close'
  | 'stop_breached'
  | 'agent_exit'
  | 'flatten'
  | 'stop';
export interface SellMark {
  ev: Ev;
  cause: ExitCause;
  /** the sell left the account flat */
  closes: boolean;
  /** bar of the cause event (the request), null when inferred */
  requestBar: number | null;
}

/** What the trade looks like at bar `sh`, from the events that have happened by then and the server's per-bar position. */
export interface Trade {
  vis: Ev[];
  /** shares held at the bar (server `position_by_bar`) */
  held: number;
  /** the buy fills seen by the bar */
  buys: Ev[];
  /** shares bought by the bar (server `position_by_bar`, or `trade` once a sell has happened) */
  buyQty: number;
  /** average entry price of the shares bought by the bar */
  avg: string | null;
  exit: Ev | undefined;
  t1: Ev | undefined;
  /** the closing sell when the final target (Target 2) fired: `exit.triggered` with rule `final_target` before it */
  t2: Ev | undefined;
  flatten: boolean;
  v2Bar: number | null;
  planned: boolean;
  declined: boolean;
  gate: Ev | undefined;
  submitted: boolean;
  full: boolean;
  /** every sell fill seen by the bar, oldest first, with its cause */
  sells: SellMark[];
}

/** The plan as it stood at bar `sh` (the server's `plan_by_bar`), else the plan the snapshot ends with. */
export const planAt = (d: RoomData, sh: number): PlanData | null => d.planByBar[sh] ?? d.plan;

export function tradeAt(d: RoomData, sh: number): Trade {
  const vis = d.events.filter((e) => e.bar <= sh);
  const at = d.positionByBar[sh] ?? (sh >= d.rank && d.position ? { shares: d.position.held, avg: d.position.avg } : null);
  const buys = vis.filter((e) => e.qty > 0);
  let exit: Ev | undefined;
  let t1: Ev | undefined;
  for (const e of vis) {
    if (e.qty >= 0) continue;
    // a sell that leaves the account flat at its bar closes the trade; any other sell is the scale-out
    if (d.positionByBar[e.bar]?.shares === 0) exit ??= e;
    else t1 ??= e;
  }
  // after a sell the shares held no longer say how many were bought: the server keeps the entry
  const sold = !!exit || !!t1;
  const buyQty = sold ? (d.entry?.qty ?? at?.shares ?? 0) : (at?.shares ?? 0);
  const t2Rule = vis.find((e) => e.type === EVENT.exitTriggered && ruleOf(e.envelope) === EXIT_RULE.finalTarget);
  const t2 = exit && t2Rule && exit.seq > t2Rule.seq ? exit : undefined;
  const flatten = vis.some((e) => e.type === EVENT.flattenPlanned);
  const sells = vis
    .filter((e) => e.qty < 0)
    .map((ev): SellMark => {
      const closes = ev === exit;
      const intent = intentOf(ev.envelope);
      const known = intent ? d.exitCauses.get(intent) : undefined;
      if (known) return { ev, cause: known.cause, closes, requestBar: known.requestBar };
      // no join: agree with `t2` (a final_target row before the close); a partial is a scale-out only when the server
      // said so (a scale_out row before it), never by default: a partial stop or flatten must not look like a profit-take
      const scaled = vis.some((e) => e.type === EVENT.exitTriggered && ruleOf(e.envelope) === EXIT_RULE.scaleOut && e.seq < ev.seq);
      const cause: ExitCause = closes && ev === t2 ? 'final_target' : !closes && scaled ? 'scale_out' : flatten ? 'flatten' : 'stop';
      return { ev, cause, closes, requestBar: null };
    });
  const v2Bar = planAt(d, sh)?.revisions.find((r) => r.version > 1 && r.bar <= sh)?.bar ?? null;
  return {
    vis,
    held: at?.shares ?? 0,
    buys,
    buyQty,
    avg: at?.avg ?? d.entry?.avg ?? null,
    exit,
    t1,
    t2,
    flatten,
    v2Bar,
    planned: vis.some((e) => e.type === EVENT.proposalCreated),
    declined:
      vis.some((e) => e.type === EVENT.approvalDeclined) ||
      (d.status === 'Declined' && d.decisionBar !== null && sh >= d.decisionBar),
    gate: d.status === 'Abstained' ? vis.find((e) => e.type === EVENT.runAbstained) : undefined,
    submitted: vis.some((e) => e.type === EVENT.orderAcknowledged),
    full: !!d.proposal && buyQty >= d.proposal.quantity,
    sells,
  };
}

/** value of a per-bar series at a bar; the clock-time scalar stands in when the series is short */
export function atBar<T>(series: readonly (T | null)[], bar: number, fallback: T | null, clockBar: number): T | null {
  if (bar < series.length) return series[bar] ?? null;
  return bar === clockBar ? fallback : null;
}

export const clockLabel = (bar: number): string => '10:' + String(bar).padStart(2, '0');

/** Decimal string with its sign flipped (the server sends losses as positive magnitudes). Text only. */
export const negate = (d: string): string => (d.startsWith('-') ? d.slice(1) : '-' + d);

/** "+1.20" / "−1.20" style split of a signed decimal for the quote line */
export const unsigned = (d: string): string => d.replace(/^[-+−]/, '');
export const isNeg = (d: string): boolean => d.startsWith('-') || d.startsWith('−');

/**
 * A decision that waits for the user (C §4; E's Ask and B's Desk read it): the run is at review and the decision is
 * `pending_approval`. The same rule as `RoomData.pending`.
 */
export function isAwaitingDecision(run: Schemas['Run'], decision: Schemas['Decision'] | null | undefined): boolean {
  return run.status === 'Review ready' && decision?.status === 'pending_approval';
}
