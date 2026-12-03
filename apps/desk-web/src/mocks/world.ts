/**
 * State and rules of the Ennead mock server: two books (paper and live), the KITE session of the reference mock
 * (docs/design/ennead-reference.html: initial(), eventsFor, laneData, receiptOf, economics, gates), live access
 * and the model-routing drafts. Handlers (`handlers/*.ts`) only map this state to API shapes.
 *
 * All money here is integer cents (`money.ts`); responses carry decimal strings.
 */
import { Failure } from './failure';
import {
  ALLOWED_TOOLS, BARS, CLOSE_CENTS, DUTIES, EV, FINAL_TARGET_CENTS, GATEWAY_SEGS, GUARD_KEYS, LANE_DEFS, LANE_DONE, LAST_BAR, MARKET_OPEN_CASH,
  MODEL_META, PROVIDER_CATALOG, PROTECTED_GUARDS, ROLE_COST, ROLE_KEYS, ROLE_NAMES, ROLE_PROVIDER, SHORT_ROLE, T2_FIXTURE, TARGET_FILL_CLOSE_CENTS,
  UNKNOWN_MODEL, barsFrom, type EvRow, type FixtureSlug, type GuardKey, type Seg,
} from './fixture';
import { divRound, fmt, toCents, usd, type Cents } from './money';
import {
  LOSS_CODES, LOSS_LIMIT_MESSAGE, boundsView, centsOrNull, crewTerms, grid, onGrid, pointAt, stopBounds, target2Bounds, type GateRefusal,
  type PlanPoint,
} from './plan';
import { clone, digest, seed, uuid } from './seed';
import { eventTypeOf, payloadOf, storedKind } from './events';
import { createEventHub } from './sse';

export type Env = 'paper' | 'live';
export type Handler = (params: Record<string, string>, body: any, headers: Record<string, string>) => unknown;

export const ACTIVE = ['Accepted', 'Partial fill', 'Open', 'Exiting'];
export const TERMINAL = ['Closed', 'Declined', 'Abstained'];
/** `messages` of contracts/test-vectors/live-access.json (a unit test compares them with the file) */
export const BLOCKED = {
  operator_disabled: 'Live trading is turned off by the operator. Nothing can be sent to a live broker.',
  not_live_account: 'This is not a live account.',
  no_connection: 'Live trading is locked: choose a live broker connection.',
  robinhood_live: 'Robinhood live is not supported.',
  connection_not_alpaca_live: 'Live trading is locked: the live account must route to Alpaca live.',
  no_paper_proof: 'Live trading is locked: close and reconcile at least one paper trade first.',
  no_limits: 'Live trading is locked: save the live limits.',
  invalid_limits: 'Live trading is locked: the live limits are inconsistent.',
  no_authority: 'Live trading is locked: choose the live authority.',
  revoked: 'Live trading was revoked. Unlock again to trade live.',
  not_unlocked: 'Live trading is locked: type GO LIVE to unlock.',
  authority_expired: 'Live authority has expired. Unlock again to trade live.',
  account_locked: 'Live trading is locked on this account.',
  review_required: 'Live authority requires a human to approve every proposal.',
  fixture_run: 'Live entries need a real market-data run.',
} as const;

export const TENANT_ID = uuid(1);
export const ACCOUNT_ID: Record<Env, string> = { paper: uuid(2), live: uuid(4) };
const START = Date.parse('2026-11-20T15:00:00Z');
const NOW0 = Date.parse('2026-11-20T15:10:00Z');
const MINUTE = 60_000;
const iso = (ms: number) => new Date(ms).toISOString().replace('.000', '');
export const barTime = (bar: number) => iso(START + bar * MINUTE);
/**
 * A Market run in the mock replays the same 24 one-minute candles, but on the wall-clock shape the server sends: bars are
 * numbered by the minute of the regular session (09:30 ET = 0), so the fixture's 10:00 bar is minute 30. Only the
 * responses are shifted (`MARKET_OFFSET`); the world keeps counting from 0. Timestamps do not move.
 */
export const MARKET_OFFSET = 30;
export const MARKET_SESSION_START = '2026-11-20T14:30:00Z';
/** seconds a Market decision stays open (wall clock) */
export const MARKET_DECISION_SECONDS = 60;
export const offsetOf = (r: { source?: 'market' }) => (r.source === 'market' ? MARKET_OFFSET : 0);
export const clockAt = (bar: number) => '10:' + String(bar).padStart(2, '0');

export interface MandateRec {
  id: string;
  env: Env;
  name: string;
  capital: Cents;
  loss: Cents;
  stress: Cents;
  dayLoss: Cents;
  budget: Cents;
  strategy: string;
  authority: 'review' | 'auto_paper' | 'research_only';
  paused: boolean;
  revision: number;
  activeRevision: number | null;
  status: 'draft' | 'active';
  /** the strategy versions the mandate pins (A §4.1); absent = the world's default for its strategy */
  versions?: string[];
  /** finding edge 7: the paper-only exploration lane (absent = off) */
  exploration?: boolean;
  /** SW2: `policy.overnight_exposure`, paper only (absent = off) */
  overnight?: boolean;
}

/** A person's plan change stored on approval (`desk.decision_amendment`), in cents. */
export interface AmendmentRec {
  stop: Cents;
  t2: Cents | null;
  plannedLoss: Cents;
  stressExit: Cents;
  stressLoss: Cents;
  digest: string;
  at: string;
}

export interface RunRec {
  uuid: string;
  id: string;
  env: Env;
  mandateId: string;
  mandateRevision: number;
  mandateName: string;
  mandateAuthority: string;
  status: string;
  bar: number;
  auto: boolean;
  answer?: 'approve' | 'decline';
  flat?: { bar: number; qty: number; price: Cents; cancel: number };
  cancelled?: boolean;
  /** the receipt waits on a model invoice (allocated model and other costs not posted): status provisional, revision 1 */
  receiptPending?: boolean;
  /** the receipt revision last published (1 until a later revision is) */
  receiptRevision?: number;
  reason: string | null;
  /** `Run.terminal_reason_code` of a run a policy gate ended (GateCode) */
  reasonCode?: string;
  fixture: string;
  /** a Market run (wall clock, real quotes for `symbol`); absent = a fixture run */
  source?: 'market';
  symbol?: string;
  /** Market runs: the wall-clock decision expiry (ms since the epoch), set when the proposal waits for you */
  expiresWall?: number;
  createdAt: string;
  decisionId: string;
  pins: any[];
  speed: 1 | 2 | 4;
  paused: boolean;
  elapsed: number;
  /** the stored events, as the API sends them */
  events: any[];
  /** the Room's transcript rows (new kinds included), each naming the event it is projected from */
  rows: any[];
  emitted: Set<string>;
  /** the approved plan change, when the person moved the stop or Target 2 */
  amendment?: AmendmentRec;
}

export interface Ev extends EvRow {
  id: number;
}

export interface LiveAccessRec {
  broker: { broker: 'Alpaca' | 'Robinhood MCP'; alias: string; ref: string } | null;
  limitsSaved: boolean;
  authority: 'review' | 'auto' | null;
  expiryChoice: 'session' | '7d' | '30d' | null;
  expiresAt: string | null;
  unlocked: boolean;
  unlockedAt: string | null;
  revoked: boolean;
  revokedAt: string | null;
  revision: number;
}

export interface WorldOptions {
  autoPace?: boolean;
  /** DESK_LIVE_TRADING; the mock server simulates the venue, so it defaults to true */
  operatorEnabled?: boolean;
  /**
   * Behave like the real gate for live entries: a run derived from a fixture is refused with the contract's
   * `fixture_run` message once live is otherwise ready. Off by default: the mock simulates the venue.
   */
  realGate?: boolean;
  /**
   * Keep the world in `sessionStorage` under this key: saved after every request and every clock tick, restored on
   * start, so a page reload keeps guards, paused entries, preferences and run progress. Empty storage starts fresh.
   */
  persist?: string;
  /** the theme the workspace preferences start with (the dev server passes the browser's first-paint cache) */
  theme?: 'light' | 'dark';
  /**
   * The session fixture of the seeded runs (A §7, revision 3). Default `earnings-session-t2`: strategy `event-continuation@5`
   * with Target 2 at 51.10, as v8 parity shows it; its mandates pin `@5`. `earnings-session` is the `@3` world (no final
   * target, `bounds.target2: null`).
   */
  fixture?: FixtureSlug;
  /** A world in which Target 2 fills: closes from bar 21 are 51.14, 51.18, 51.05 (A §7). Implies the t2 fixture. */
  targetFills?: boolean;
}

/** The dev server starts the workspace on the theme the browser last painted (a first-paint cache of the preference). */
function cachedTheme(): 'light' | 'dark' {
  try {
    return globalThis.localStorage?.getItem('ennead-theme') === 'dark' ? 'dark' : 'light';
  } catch {
    return 'light';
  }
}

const envText = (env: Env, t: string) => (env === 'live' ? t.replace(/Paper gateway/g, 'Broker gateway').replace(/\bpaper /g, 'live ') : t);
const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

export function createWorld(options: WorldOptions = {}) {
  const base = seed().data;
  let ids = 9000;
  let minutes = 0;
  const now = () => iso(NOW0 + minutes * MINUTE);
  const operatorEnabled = options.operatorEnabled ?? true;
  const targetFills = !!options.targetFills;
  /** the session fixture of the seeded runs; a new run names its own */
  const fixture: FixtureSlug = targetFills ? T2_FIXTURE : options.fixture ?? T2_FIXTURE;
  /** the world's session closes and candles (a Target 2 world lifts the closes from bar 21) */
  const closes: Cents[] = targetFills ? TARGET_FILL_CLOSE_CENTS : CLOSE_CENTS;
  const bars = targetFills ? barsFrom(closes) : BARS;
  /** what "Event continuation" pins in this world: `@5` (Target 2) or `@3` */
  const defaultVersion = fixture === T2_FIXTURE ? 'event-continuation@5' : 'event-continuation@3';

  // ---- book state -------------------------------------------------------------------------------------------
  const accounts: Record<Env, { paused: boolean; pause_epoch: number; egress_enabled: boolean }> = {
    paper: { paused: false, pause_epoch: 0, egress_enabled: true },
    live: { paused: false, pause_epoch: 0, egress_enabled: true },
  };
  const guards: Record<Env, Record<GuardKey, boolean>> = {
    paper: Object.fromEntries(GUARD_KEYS.map((k) => [k, true])) as Record<GuardKey, boolean>,
    live: Object.fromEntries(GUARD_KEYS.map((k) => [k, true])) as Record<GuardKey, boolean>,
  };
  const mandates: MandateRec[] = [
    {
      id: uuid(10), env: 'paper', name: 'Event-driven equities', capital: 205000, loss: 2500, stress: 5500, dayLoss: 10000, budget: 300,
      strategy: 'Event continuation', authority: 'review', paused: false, revision: 1, activeRevision: 1, status: 'active', versions: [defaultVersion],
    },
    {
      id: uuid(11), env: 'live', name: 'Live · event-driven equities', capital: 205000, loss: 2500, stress: 5500, dayLoss: 10000, budget: 300,
      strategy: 'Event continuation', authority: 'review', paused: false, revision: 1, activeRevision: 1, status: 'active', versions: [defaultVersion],
    },
  ];
  /** the strategy versions a mandate pins (A §4.1: a new or edited Event continuation mandate pins the world's version) */
  const versionsOf = (m: MandateRec): string[] =>
    m.versions ?? [m.strategy === 'Event continuation' ? defaultVersion : m.strategy === 'Range breakout' ? 'range-breakout@2' : 'trend-following@4'];
  /** `Mandate.runnable_fixtures`: the fixtures whose primary pair the mandate's pins allow (`fixture_strategies_for`) */
  const runnableFixtures = (m: MandateRec): string[] => {
    const v = versionsOf(m);
    if (v.includes('event-continuation@5')) return ['earnings-session', 'wide-spread-session', 'earnings-session-t2'];
    return v.includes('event-continuation@3') ? ['earnings-session', 'wide-spread-session'] : [];
  };
  let preferences: any = {
    workspace_name: 'Ennead workspace', timezone: 'America/New_York', density: 'Comfortable', show_exposure_alerts: true,
    watchlist: [] as string[], theme: options.theme ?? cachedTheme(),
  };
  const activity: { time: string; kind: string; message: string }[] = [
    { time: iso(NOW0), kind: 'Research', message: 'R-1042 · KITE proposal ready for review' },
  ];
  const log = (kind: string, message: string) => activity.unshift({ time: now(), kind, message });
  const evaluations: any[] = [];
  const connections: any[] = clone(base.listConnections.items);
  /** the market universe of each connection (symbols a Market run may trade): empty until set, as the contract says */
  const universes: Record<string, string[]> = {};
  /** the data feed each connection is ingested from (default iex) */
  const feeds: Record<string, 'iex' | 'sip'> = {};
  const universeOf = (connectionId: string): string[] => universes[connectionId] ?? [];
  const feedOf = (connectionId: string | undefined): 'iex' | 'sip' => (connectionId && feeds[connectionId]) || 'iex';
  /**
   * The book's own Alpaca connection: paper = the paper Alpaca connection; live = the connection chosen in live access
   * (step 1 creates it). Never the other book's.
   */
  const bookConnection = (env: Env) => connections.find((c) => c.broker === 'alpaca' && c.environment === env);
  const marketSymbols = (env: Env): string[] => {
    const c = bookConnection(env);
    return c ? universeOf(c.connection_id) : [];
  };
  const strategies: any[] = clone(base.listStrategyVersions.items).map((v: any) => ({
    ...v,
    known_failure: 'Headline later corrected by the issuer',
  }));

  // ---- providers and model profiles (shared by both books, as in the reference mock) ------------------------
  const providers: any[] = Object.entries(PROVIDER_CATALOG).map(([type, c], i) => ({
    id: uuid(7000 + i), name: type + ' fixture', type, endpoint: c.endpoint, models: [...c.models], credential: 'fixture',
    credential_label: 'Built-in fixture', verified: true, assigned_roles: 0,
  }));
  const publishedOf = (i: number) => {
    const p = providers[ROLE_PROVIDER[i]!];
    return {
      provider: p.id, model: p.models[0], reason: 'default', output: 1800, cap: '0.08', day: '3.00', timeout: 15,
      prompt: DUTIES[i] + '. Return a cited structured result.', fallback: '', tools: [...ALLOWED_TOOLS[i]!], rounds: 2, retries: 1,
      context: 8192, memory: 'Run and mandate', rev: 1, digest: digest(100 + i),
    };
  };
  const profiles: any[] = ROLE_KEYS.map((role, i) => ({
    profile_id: 'paper.' + role, role, index: i, name: ROLE_NAMES[i], duty: DUTIES[i], allowed_tools: [...ALLOWED_TOOLS[i]!],
    published: publishedOf(i), draft: null, draft_tested: false,
  }));
  const refreshAssigned = () =>
    providers.forEach((p) => (p.assigned_roles = profiles.filter((x) => x.published.provider === p.id).length));
  refreshAssigned();
  const pinsNow = () =>
    profiles.map((p) => ({
      role: p.role, profile_id: p.profile_id, revision: p.published.rev, provider_type: providers.find((x) => x.id === p.published.provider)?.type ?? 'Custom',
      model: p.published.model, tools: [...p.published.tools],
    }));

  // ---- live access -------------------------------------------------------------------------------------------
  const live: LiveAccessRec = {
    broker: null, limitsSaved: false, authority: null, expiryChoice: null, expiresAt: null, unlocked: false, unlockedAt: null, revoked: false,
    revokedAt: null, revision: 1,
  };

  // ---- runs ---------------------------------------------------------------------------------------------------
  const runs: RunRec[] = [];
  const hub = createEventHub((runId) => {
    const r = find(runId);
    return r.events.map((e) => eventView(r, e));
  });
  /** a stored event as the API sends it: Market runs number its bar by the session minute */
  function eventView(r: RunRec, e: any) {
    const off = offsetOf(r);
    if (!off) return e;
    return {
      ...e,
      summary: symbolText(r, e.summary),
      ...(e.display ? { display: { ...e.display, bar: e.display.bar + off, title: symbolText(r, e.display.title), detail: symbolText(r, e.display.detail) } } : {}),
    };
  }
  /** the fixture's story names KITE; a Market run tells it about its own symbol */
  function symbolText(r: RunRec, text: string) {
    return r.source === 'market' && typeof text === 'string' ? text.replace(/\bKITE\b/g, r.symbol!) : text;
  }

  function find(runId: string): RunRec {
    const r = runs.find((x) => x.uuid === runId);
    if (!r) throw new Failure(404, 'NOT_FOUND', 'Run not found.');
    return r;
  }
  /** A run read with `environment` answers 404 for a run of the other book (no cross-mode reads). */
  function findIn(runId: string, environment?: string): RunRec {
    const r = find(runId);
    if (environment && environment !== r.env) throw new Failure(404, 'NOT_FOUND', 'Run not found.');
    return r;
  }
  const runsOf = (env: Env) => runs.filter((r) => r.env === env);
  const mandate = (id: string): MandateRec => {
    const m = mandates.find((x) => x.id === id);
    if (!m) throw new Failure(404, 'NOT_FOUND', 'Mandate not found.');
    return m;
  };
  const envOfAccount = (accountId: string): Env => {
    const env = (Object.keys(ACCOUNT_ID) as Env[]).find((e) => ACCOUNT_ID[e] === accountId);
    if (!env) throw new Failure(404, 'NOT_FOUND', 'Account not found.');
    return env;
  };
  const envLabel = (env: Env) => (env === 'live' ? 'Live' : 'Paper');
  /** who desk-api names in an activity row: the signed-in person's display name (crates/storage workspace::actor_name) */
  const actor = (): string => base.getMe?.user?.display_name ?? 'the desk';
  /** desk-api prefixes Execution rows of the live book with "Live · " */
  const livePrefix = (env: Env) => (env === 'live' ? 'Live · ' : '');
  const isPending = (r: RunRec) => r.status === 'Review ready' && !r.auto && !r.answer;

  // ---- strategy, final target and effective terms (A §4.1, §4.2) ------------------------------------------------
  /**
   * The run's strategy version: a fixture run of `earnings-session-t2` selects `@5` and of `earnings-session` `@3`; a Market
   * run of a `@5` world's mandate runs the paired market `@6` (MARKET_SIBLING), else the existing market strategy.
   */
  function strategyOf(r: RunRec): { id: string; label: string } {
    const id = r.source === 'market' ? (fixture === T2_FIXTURE ? 'event-continuation@6' : 'event-continuation@3') : r.fixture === T2_FIXTURE ? 'event-continuation@5' : 'event-continuation@3';
    return { id, label: 'Event continuation v' + id.split('@')[1] };
  }
  const hasFinalTarget = (r: RunRec) => /@[56]$/.test(strategyOf(r).id);
  /** the reference copy names "Event continuation v3"; a run of another version prints its own (rulings §13) */
  const versionText = (r: RunRec, text: string) => text.replace(/Event continuation v3/g, strategyOf(r).label);
  /** the crew's terms of the run's proposal (the final target only for a strategy that has one) */
  const crewOf = (r: RunRec) => crewTerms(hasFinalTarget(r) ? FINAL_TARGET_CENTS : null);
  /** `Decision.effective`: the proposal's terms unless the person changed the plan on approval */
  function effectiveOf(r: RunRec): { stop: Cents; t2: Cents | null; plannedLoss: Cents; stressExit: Cents; stressLoss: Cents } {
    const a = r.amendment;
    if (a) return { stop: a.stop, t2: a.t2, plannedLoss: a.plannedLoss, stressExit: a.stressExit, stressLoss: a.stressLoss };
    const c = crewOf(r);
    return { stop: c.crewStop, t2: c.crewT2, plannedLoss: c.plannedLoss, stressExit: c.stressExit, stressLoss: c.stressLoss };
  }
  /** In a Target 2 world: the bar whose close reaches the effective Target 2 (after the bar-20 scale-out fill) and the fill bar. */
  function t2Exit(r: RunRec): { trigger: number; fill: number } | null {
    const t2 = effectiveOf(r).t2;
    if (!targetFills || t2 === null) return null;
    for (let b = 21; b < LAST_BAR; b++) if (closes[b]! >= t2) return { trigger: b, fill: b + 1 };
    return null;
  }
  /** "Stop $49.50 → $49.60. Target 2 $51.10 → $51.00. Planned loss $20.80." without the parts that did not change */
  function changeText(r: RunRec): string {
    const c = crewOf(r);
    const e = effectiveOf(r);
    const parts: string[] = [];
    if (e.stop !== c.crewStop) parts.push(`Stop ${usd(c.crewStop)} → ${usd(e.stop)}.`);
    if (e.t2 !== null && c.crewT2 !== null && e.t2 !== c.crewT2) parts.push(`Target 2 ${usd(c.crewT2)} → ${usd(e.t2)}.`);
    if (e.plannedLoss !== c.plannedLoss) parts.push(`Planned loss ${usd(e.plannedLoss)}.`);
    return parts.join(' ');
  }
  /** the Outcome reviewer's line, rebuilt from the fill rows (fees 10 cents a fill, model 0.84, other 0.16 on fixture runs) */
  function receiptText(r: RunRec, rows: EvRow[]): string {
    const fills = rows.filter((e) => e.qty);
    const gross = fills.reduce((n, e) => n - e.qty * toCents(e.price), 0);
    const fees = fills.length * 10;
    const other = r.source === 'market' ? 0 : 16;
    return `Gross gain ${usd(gross)}. Fees ${usd(fees)}, model costs $0.84 and other costs ${usd(other)} leave ${usd(gross - fees - 84 - other)}.`;
  }

  // ---- events (port of eventsFor) -----------------------------------------------------------------------------
  const mk = (bar: number, role: number, kind: string, title: string, detail: string, qty = 0, price = '0'): EvRow => ({
    bar, role, kind, title, detail, qty, price,
  });
  function eventsFor(r: RunRec): Ev[] {
    const E = envLabel(r.env).toLowerCase();
    const baseRows = EV.map((e) => ({ ...e }));
    let out: EvRow[];
    if (r.status === 'Abstained') {
      out = [...baseRows.slice(0, 2), mk(6, 2, 'Gate', 'Entry blocked', r.reason || 'An eligibility check failed. No proposal was made.')];
    } else {
      // a proposal without a final target (@3) has no "rest at $51.10" in its plan
      const pre = baseRows
        .filter((e) => e.bar <= 10)
        .map((e) => (e.title === 'Plan v1 proposed' && !hasFinalTarget(r) ? { ...e, detail: e.detail.replace(' and the rest at $51.10', '') } : e));
      const ask = r.auto
        ? [mk(10, 6, 'Decision', 'Cleared to trade', `Every limit you set was rechecked: ${usd(effectiveOf(r).plannedLoss)} planned loss against ${usd(mandate(r.mandateId).loss)}, ${usd(effectiveOf(r).stressLoss)} gap case against ${usd(mandate(r.mandateId).stress)}. No approval is needed under this mandate.`)]
        : [mk(10, 6, 'Asked', 'Approval requested', 'Asked you to approve buying 40 KITE at up to $50.05, or decline.')];
      if (!r.auto && r.answer === 'approve') {
        if (r.amendment) ask.push(mk(10, -2, 'Answered', 'You changed the plan', changeText(r)));
        ask.push(mk(10, -2, 'Answered', 'You approved', `The ${E} order was released to the gateway.`));
      }
      if (!r.auto && r.answer === 'decline') ask.push(mk(10, -2, 'Answered', 'You declined', 'Nothing was sent.'));
      if (r.cancelled) {
        const submitted = baseRows.find((e) => e.title === 'Entry submitted')!;
        out = [
          ...pre, ...ask, submitted,
          mk(11, -2, 'Answered', 'You cancelled', 'The working order was pulled before any fill.'),
          mk(11, -1, 'Gate', 'Order cancelled', 'The unfilled limit order was cancelled. No shares were bought.'),
        ];
      } else if (r.answer === 'decline' || r.status === 'Declined') {
        out = [...pre, ...ask, mk(10, -1, 'Gate', 'Proposal declined', `No ${E} order was sent. Research costs stay with the run.`)];
      } else {
        let post = baseRows.filter((e) => e.bar > 10);
        const x = t2Exit(r);
        if (x) {
          // Target 2 fills (A §5.4): the Monitor's exit order, the gateway's fill and the reconciled receipt
          const t2 = effectiveOf(r).t2!;
          post = post.filter((e) => e.bar <= 20);
          post.push(
            mk(x.trigger, 7, 'Order', 'Target 2 reached', `The close of ${usd(closes[x.trigger]!)} reached ${usd(t2)}. Selling the last 15 shares at market.`),
            mk(x.fill, -1, 'Sell', 'Target 2 filled', `Sold 15 at ${usd(closes[x.fill]!)}. The paper account is flat.`, -15, fmt(closes[x.fill]!)),
          );
          post.push(mk(x.fill, 8, 'Review', 'Receipt reconciled', receiptText(r, post)));
        }
        if (r.flat) {
          const b = r.flat.bar;
          post = post.filter((e) => e.bar < b);
          post.push(
            mk(b, -2, 'Answered', 'You flattened', r.flat.cancel ? `Cancel the ${r.flat.cancel} working shares and sell everything at market.` : 'Sell everything at market.'),
            mk(b, -1, 'Sell', 'Position flattened', `${r.flat.qty} shares sold at ${usd(r.flat.price)}. The ${E} account is flat.`, -r.flat.qty, fmt(r.flat.price)),
            mk(b, 8, 'Review', 'Receipt reconciled', 'Reconciled the flattened position, fees and model costs.'),
          );
        }
        out = [...pre, ...ask, ...post];
      }
    }
    return out.map((e, i) => ({ ...e, title: envText(r.env, versionText(r, e.title)), detail: envText(r.env, versionText(r, e.detail)), id: e.bar * 100 + i }));
  }
  const fillsFor = (r: RunRec, i = r.bar) => eventsFor(r).filter((e) => e.qty && e.bar <= i);
  function holdings(r: RunRec, i = r.bar) {
    const fills = fillsFor(r, i);
    return {
      fills,
      shares: fills.reduce((n, e) => n + e.qty, 0),
      cash: fills.reduce((n, e) => n - e.qty * toCents(e.price) - 10, 0),
    };
  }
  const closeAt = (i: number): Cents => closes[Math.min(Math.max(i, 0), LAST_BAR)]!;
  /** market P&L after fees: cash flow + marked shares; null before the first fill */
  function markPnl(r: RunRec, i: number): Cents | null {
    const h = holdings(r, i);
    return h.fills.length ? h.cash + h.shares * closeAt(i) : null;
  }
  function receiptOf(r: RunRec) {
    const f = fillsFor(r, 999);
    const buys = f.filter((e) => e.qty > 0);
    const sells = f.filter((e) => e.qty < 0);
    const basis = buys.reduce((n, e) => n + e.qty * toCents(e.price), 0);
    const proceeds = sells.reduce((n, e) => n - e.qty * toCents(e.price), 0);
    const gross = proceeds - basis;
    const fees = f.length * 10;
    const cash = gross - fees;
    const buyQty = buys.reduce((n, e) => n + e.qty, 0);
    return {
      // a Market run's receipt has no allocation pools (no llm_allocated / other_allocated): direct model cost only
      fills: f, basis, proceeds, gross, fees, cash, llm: 84, other: r.source === 'market' ? 0 : 16, net: cash - (r.source === 'market' ? 84 : 100),
      avg: buyQty ? divRound(basis, buyQty) : null,
    };
  }

  // ---- model spend and lanes (port of laneData / spendAt) -------------------------------------------------
  function laneData(r: RunRec) {
    const ev = eventsFor(r);
    const lastEv = Math.max(...ev.map((e) => e.bar));
    const ended = TERMINAL.includes(r.status);
    const endBar = ended ? lastEv + 1 : 99;
    const lanes = ROLE_NAMES.map((full, i) => ({
      role: i, name: SHORT_ROLE[i]!, full, segs: LANE_DEFS[i]!.map((s) => [...s] as Seg), done: LANE_DONE[i]! === 99 ? endBar : LANE_DONE[i]!,
    }));
    lanes.push({ role: -1, name: 'Gateway', full: r.env === 'live' ? 'Broker gateway' : 'Paper gateway', segs: GATEWAY_SEGS.map((s) => [...s] as Seg), done: endBar });
    const x = t2Exit(r);
    if (x) {
      // the last sale and the reconciliation happen at the Target 2 fill bar
      const at = (s: Seg): Seg => (s[0] === 23 ? [x.fill, x.fill + 1, s[2]] : s);
      lanes[9]!.segs = lanes[9]!.segs.map(at);
      lanes[8]!.segs = lanes[8]!.segs.map(at);
    }
    const you = { role: -2, name: 'You', full: 'You', segs: (r.auto ? [] : r.answer ? [[10, 11, 'answer']] : isPending(r) ? [[10, 99, 'wait']] : []) as Seg[], done: 99 };
    if (r.flat) {
      const b = r.flat.bar;
      lanes.forEach((l) => (l.segs = l.segs.filter((s) => s[0] < b)));
      lanes[9]!.segs.push([b, b + 1, 'tool']);
      lanes[8]!.segs.push([b, b + 1, 'think']);
      you.segs.push([b, b + 1, 'answer']);
    }
    // v8 laneData: an abstained run stops at the spread check; only the Technical analyst works at bar 6
    if (r.status === 'Abstained') lanes.forEach((l) => l.role !== 2 && (l.segs = l.segs.filter((s) => s[0] < 6)));
    if (ended)
      lanes.forEach((l) => {
        l.segs = l.segs.filter((s) => s[0] < endBar).map((s) => [s[0], Math.min(s[1], endBar), s[2]] as Seg);
        l.done = Math.min(l.done, endBar);
      });
    lanes.push(you);
    return lanes;
  }
  function spendAt(r: RunRec, k: number): Cents {
    const lanes = laneData(r);
    let s = 0;
    for (let i = 0; i < 9; i++) {
      const f = lanes[i]!.segs[0];
      if (f && f[0] <= k) s += ROLE_COST[i]!;
    }
    return s;
  }
  function crewStates(r: RunRec, k = r.bar) {
    const lanes = laneData(r);
    return ROLE_NAMES.map((_, i) => {
      const l = lanes[i]!;
      const f = l.segs[0];
      if (!f || f[0] > k) return 'queued';
      let st: string = k >= l.done ? 'done' : 'idle';
      l.segs.forEach((s) => {
        if (k >= s[0] && k < s[1]) st = s[2];
      });
      return st;
    });
  }

  // ---- gates and economics ------------------------------------------------------------------------------------
  function economics(env: Env) {
    let cash = toCents(MARKET_OPEN_CASH[env]);
    let reserved = 0, mark = 0, open = 0, net = 0, closedN = 0, gross = 0, fees = 0;
    for (const r of runsOf(env)) {
      const h = holdings(r);
      cash += h.cash;
      if (h.shares) {
        open += h.shares;
        mark += h.shares * closeAt(r.bar);
      }
      if (r.status === 'Accepted') reserved += 200300;
      if (r.status === 'Partial fill') reserved += 120290;
      if (r.status === 'Closed') {
        const x = receiptOf(r);
        closedN++;
        net += x.net;
        gross += x.gross;
        fees += x.fees;
      }
    }
    return { cash, reserved, mark, open, equity: cash + mark, net, closedN, gross, fees };
  }
  const liveExpired = () => live.expiresAt !== null && Date.parse(live.expiresAt) <= NOW0 + minutes * MINUTE;
  const proofRuns = () => runsOf('paper').filter((r) => r.status === 'Closed');
  /**
   * First refusal of test-vectors/live-access.json#live_ready_order, or null when live is ready.
   * `unlockGranted` answers the same question as if GO LIVE had been typed (the unlock endpoint's readiness check).
   */
  function liveCheck(unlockGranted = false): { key: keyof typeof BLOCKED; message: string } | null {
    const fail = (key: keyof typeof BLOCKED) => ({ key, message: BLOCKED[key] });
    if (!operatorEnabled) return fail('operator_disabled');
    if (!live.broker) return fail('no_connection');
    if (live.broker.broker !== 'Alpaca') return fail('robinhood_live');
    if (proofRuns().length < 1) return fail('no_paper_proof');
    if (!live.limitsSaved) return fail('no_limits');
    if (!live.authority) return fail('no_authority');
    if (live.revoked && !unlockGranted) return fail('revoked');
    if (!live.unlocked && !unlockGranted) return fail('not_unlocked');
    if (liveExpired()) return fail('authority_expired');
    return null;
  }
  /** Exits (flatten, stop, cancel) stay allowed while the flag is on and a live connection exists; steps never block them. */
  function exitCheck(): { key: keyof typeof BLOCKED; message: string } | null {
    const fail = (key: keyof typeof BLOCKED) => ({ key, message: BLOCKED[key] });
    if (!operatorEnabled) return fail('operator_disabled');
    if (!live.broker) return fail('no_connection');
    if (live.broker.broker !== 'Alpaca') return fail('robinhood_live');
    return null;
  }
  const liveReady = () => liveCheck() === null;
  /** `kind` tells the API which error to answer with: LIVE_DISABLED is 403, the rest 422. */
  /** `terms`: the loss terms to check (default the run's effective terms, else the crew proposal's) */
  function gate(
    m: MandateRec, r?: RunRec, market = r?.source === 'market', terms?: { plannedLoss: Cents; stressLoss: Cents },
  ): { kind: 'live' | 'policy'; message: string; code?: string } | null {
    const loss = terms ?? (r ? effectiveOf(r) : { plannedLoss: 2480, stressLoss: 4660 });
    // messages and codes of contracts/test-vectors/numeric.json#gates
    const policy = (code: string, message: string) => ({ kind: 'policy' as const, message, code });
    if (m.env === 'live') {
      const failing = liveCheck();
      if (failing) return { kind: 'live', message: failing.message };
      if (options.realGate && !market) return { kind: 'live', message: BLOCKED.fixture_run };
    }
    if (accounts[m.env].paused) return policy('ACCOUNT_PAUSED', 'Account is paused. New exposure is blocked.');
    if (m.paused) return policy('MANDATE_PAUSED', 'Mandate is paused.');
    if (m.authority === 'research_only') return policy('RESEARCH_ONLY', 'Research-only mandate.');
    if (m.strategy !== 'Event continuation') return policy('STRATEGY_NOT_APPROVED', 'Strategy outside the approved mandate.');
    const e = economics(m.env);
    if (m.capital < 200300 || e.cash - e.reserved < 200300) return policy('INSUFFICIENT_CAPITAL', 'Insufficient capital to reserve $2,003.');
    if (m.loss < loss.plannedLoss || m.stress < loss.stressLoss || m.dayLoss < loss.plannedLoss) return policy('LOSS_LIMIT', LOSS_LIMIT_MESSAGE);
    if (m.budget < 84) return policy('MODEL_BUDGET', 'Fixture cost exceeds mandate model budget.');
    if (runsOf(m.env).some((x) => x !== r && x.mandateId === m.id && ACTIVE.includes(x.status))) return policy('OUTSTANDING_ORDER', 'This mandate has an outstanding order.');
    return null;
  }
  const refuse = (g: { kind: 'live' | 'policy'; message: string; code?: string }): never => {
    throw g.kind === 'live' ? new Failure(403, 'LIVE_DISABLED', g.message) : new Failure(422, 'POLICY_REJECTED', g.message, g.code ? { gate: g.code } : {});
  };

  // ---- run engine ---------------------------------------------------------------------------------------------
  /** your own events are produced by the admission service (the server's `is_human`) */
  const producer = (r: RunRec, role: number) =>
    role === -2 ? 'account.admission' : role < 0 ? (r.env === 'live' ? 'live.gateway' : 'paper.gateway') : 'research.' + ROLE_KEYS[role];

  /**
   * Appends every event of the run's history up to its bar that has not been sent yet. One mock row is one event, but
   * a decline is one event with two transcript rows ("You declined" by you, "Proposal declined" by the gateway), and an
   * approval with a plan change is one event with two rows ("You changed the plan", "You approved"), as the server
   * projects them.
   */
  function syncEvents(r: RunRec) {
    let held: Ev | undefined;
    for (const e of eventsFor(r)) {
      if (e.kind === 'Answered' && (e.title === 'You declined' || e.title === 'You changed the plan')) {
        held = e;
        continue;
      }
      const key = `${e.bar}|${e.role}|${e.title}`;
      if (e.bar > r.bar || r.emitted.has(key)) continue;
      r.emitted.add(key);
      const seq = r.events.length + 1;
      const event_id = uuid(++ids);
      const kind = storedKind(e);
      r.events.push({
        schema_version: 1, event_id, type: eventTypeOf(e), seq, tenant_id: TENANT_ID, account_id: ACCOUNT_ID[r.env], run_id: r.uuid,
        environment: r.env, parent_event_ids: [], correlation_id: r.uuid, producer: producer(r, e.role),
        occurred_at: barTime(e.bar), recorded_at: barTime(e.bar), evidence_refs: ['E-' + (14 + Math.max(0, e.role))], summary: e.title,
        payload: amendmentPayload(r, e, payloadOf(e)),
        tape: kind !== null,
        ...(kind === null ? {} : { display: { bar: e.bar, role: e.role, kind, title: e.title, detail: e.detail, qty: e.qty, price: e.price } }),
      });
      const rowOf = (x: Ev) => ({ seq, event_id, bar: x.bar, role: x.role, kind: x.kind, title: x.title, detail: x.detail, qty: x.qty, price: x.price });
      if ((e.title === 'Proposal declined' || e.title === 'You approved') && held) r.rows.push(rowOf(held));
      r.rows.push(rowOf(e));
      if (e.bar > 0) log(envLabel(r.env) + ' trace', `${r.id} · ${clockAt(e.bar)} ET · ${e.title}`);
      hub.emit(r.uuid, 'trace', eventView(r, r.events.at(-1)), seq);
    }
  }
  /** `approval.granted` carries the plan change (A §4.8) */
  function amendmentPayload(r: RunRec, e: EvRow, payload: Record<string, unknown>) {
    const a = r.amendment;
    if (!a || e.title !== 'You approved') return payload;
    const c = crewOf(r);
    return {
      ...payload,
      amendment: {
        crew_stop: fmt(c.crewStop), stop_trigger: fmt(a.stop), crew_target2: c.crewT2 === null ? null : fmt(c.crewT2), target2: a.t2 === null ? null : fmt(a.t2),
        planned_loss: fmt(a.plannedLoss), stress_exit_price: fmt(a.stressExit), stress_loss: fmt(a.stressLoss), terms_digest: a.digest,
      },
    };
  }
  const sharesHeld = (r: RunRec) => holdings(r).shares;
  function runView(r: RunRec) {
    return {
      run_id: r.uuid, display_id: r.id, account_id: ACCOUNT_ID[r.env], environment: r.env, mandate_id: r.mandateId,
      mandate_revision: r.mandateRevision, mandate_name: r.mandateName, mandate_authority: r.mandateAuthority, status: r.status,
      variant: 'full_team', fixture: r.source === 'market' ? null : r.fixture, created_at: r.createdAt,
      decision_id: r.bar >= 10 && r.status !== 'Abstained' ? r.decisionId : null,
      reason: r.reason, ...(r.reasonCode ? { terminal_reason_code: r.reasonCode } : {}), shares_held: sharesHeld(r), profile_pins: r.pins,
      ...(r.source === 'market' ? { run_source: 'market', market_symbol: r.symbol } : {}),
    };
  }
  function clockView(r: RunRec) {
    if (r.source === 'market')
      // wall clock: the minute of the regular session; it cannot be paused, sped up or scrubbed
      return {
        clock_kind: 'wall', bar: r.bar + MARKET_OFFSET, last_bar: 389, session_start: MARKET_SESSION_START, now: barTime(r.bar), pace_mode: 'stream',
        pace_ms: 60_000, speed: 1, paused: false, awaiting: isPending(r) ? 'approval' : null, terminal: TERMINAL.includes(r.status),
      };
    return {
      clock_kind: 'simulated', bar: r.bar, last_bar: LAST_BAR, session_start: barTime(0), now: barTime(r.bar), pace_mode: 'stream', pace_ms: 1250,
      speed: r.speed, paused: r.paused, awaiting: isPending(r) ? 'approval' : null, terminal: TERMINAL.includes(r.status),
    };
  }
  /** Market runs: the decision expiry is wall clock (now + 60 s when the proposal starts waiting) */
  const marketExpired = (r: RunRec) => r.source === 'market' && r.expiresWall !== undefined && Date.now() >= r.expiresWall;
  function publish(r: RunRec) {
    hub.emit(r.uuid, 'clock', clockView(r));
    hub.emit(r.uuid, 'run', runView(r));
  }
  const setStatusFor = (r: RunRec, next: number) => {
    if (next === 10) {
      r.status = r.auto ? 'Researching' : 'Review ready';
      if (r.source === 'market' && !r.auto) r.expiresWall = Date.now() + MARKET_DECISION_SECONDS * 1000;
    }
    if (next === 11) r.status = 'Accepted';
    if (next === 12) r.status = 'Partial fill';
    if (next === 13) r.status = 'Open';
    if (next === 20) r.status = 'Exiting';
    const x = t2Exit(r);
    if (next >= 23 || (x && next >= x.fill)) r.status = 'Closed';
  };
  /** One bar of the simulated clock. False when the run holds (approval, gate, end). */
  function tick(r: RunRec): boolean {
    if (TERMINAL.includes(r.status) || isPending(r)) return false;
    const next = r.bar + 1;
    if (next === 11) {
      const g = gate(mandate(r.mandateId), r);
      if (g) return false;
      if (!r.auto && r.answer !== 'approve') {
        r.status = 'Review ready';
        return false;
      }
    }
    if (next > LAST_BAR) return false;
    r.bar = next;
    minutes++;
    setStatusFor(r, next);
    syncEvents(r);
    publish(r);
    return true;
  }
  function advance(r: RunRec, to: number) {
    while (r.bar < Math.min(to, LAST_BAR) && tick(r)) {
      /* one bar at a time */
    }
  }
  function newRun(m: MandateRec, fixtureSlug: string, market?: { symbol: string }): RunRec {
    const n = runsOf(m.env).length;
    const wide = !market && fixtureSlug === 'wide-spread-session';
    // a mandate that does not pin @5 cannot run the Target 2 fixture (fixture_strategies_for never returns a newer version)
    const unpinned = !market && fixtureSlug === T2_FIXTURE && !versionsOf(m).includes('event-continuation@5');
    const g = wide || unpinned ? null : gate(m, undefined, !!market);
    const reason = wide ? 'Spread of 24 bp exceeds the 15 bp ceiling.' : unpinned ? 'Strategy outside the approved mandate.' : g?.message ?? null;
    // `Run.terminal_reason_code`: the policy gate that ended the run (the server sends SPREAD_LIMIT for the wide-spread session)
    const reasonCode = wide ? 'SPREAD_LIMIT' : unpinned ? 'STRATEGY_NOT_APPROVED' : g?.code;
    const r: RunRec = {
      uuid: uuid(m.env === 'live' ? 2001 + n : 1042 + n), id: m.env === 'live' ? 'L-' + (2001 + n) : 'R-' + (1042 + n), env: m.env, mandateId: m.id,
      mandateRevision: m.revision, mandateName: m.name, mandateAuthority: m.authority, status: reason ? 'Abstained' : 'Researching',
      bar: reason ? 6 : 0, auto: m.authority === 'auto_paper', reason, fixture: fixtureSlug, createdAt: now(), decisionId: uuid(++ids),
      pins: pinsNow(), speed: 1, paused: false, elapsed: 0, events: [], rows: [], emitted: new Set(),
      ...(reasonCode ? { reasonCode } : {}),
      ...(market ? { source: 'market' as const, symbol: market.symbol } : {}),
    };
    runs.unshift(r);
    log('Research', `${r.id} · ${r.status === 'Abstained' ? 'Abstained · ' + reason : 'Research started'}`);
    syncEvents(r);
    return r;
  }
  function seedRun(env: Env, number: number, mandateId: string) {
    const m = mandate(mandateId);
    const r: RunRec = {
      uuid: uuid(number), id: (env === 'live' ? 'L-' : 'R-') + number, env, mandateId: m.id, mandateRevision: m.revision, mandateName: m.name,
      mandateAuthority: m.authority, status: 'Review ready', bar: 10, auto: false, reason: null, fixture,
      createdAt: iso(NOW0), decisionId: uuid(number + 4000), pins: pinsNow(), speed: 1, paused: false, elapsed: 0, events: [], rows: [], emitted: new Set(),
    };
    runs.push(r);
    syncEvents(r);
    return r;
  }
  seedRun('paper', 1042, uuid(10));
  seedRun('live', 2001, uuid(11));
  // the seeded events are history: they do not belong in the activity log twice
  activity.splice(0, activity.length - 1);

  // ---- plan negotiation (A §4.2, §4.3) --------------------------------------------------------------------------
  /** the average entry once a fill exists, else the fixture's expected entry (50.03) */
  function entryRef(r: RunRec): Cents {
    const buys = holdings(r).fills.filter((f) => f.qty > 0);
    const qty = buys.reduce((n, f) => n + f.qty, 0);
    return qty ? divRound(buys.reduce((n, f) => n + f.qty * toCents(f.price), 0), qty) : 5003;
  }
  const proposalDigest = (r: RunRec) => digest(60 + (Number(r.id.slice(2)) % 1000));
  const limitsOf = (m: MandateRec) => ({ loss: m.loss, stress: m.stress, dayLoss: m.dayLoss, dayUsed: 0 });
  const digestContext = (r: RunRec) => ({ decision_id: r.decisionId, proposal_digest: proposalDigest(r), mandate_revision: r.mandateRevision });
  /** a refusing gate other than the loss limits: every point carries it as a `GATE` issue */
  function otherGate(r: RunRec): GateRefusal | null {
    const g = gate(mandate(r.mandateId), r, undefined, { plannedLoss: 0, stressLoss: 0 });
    if (!g) return null;
    return { code: g.kind === 'live' ? 'LIVE_DISABLED' : g.code ?? 'LOSS_LIMIT', message: g.message };
  }
  /** `PlanOptions`: the whole grid while the decision waits for you; afterwards only the crew point, not editable */
  function planGrid(r: RunRec) {
    const m = mandate(r.mandateId);
    const terms = crewOf(r);
    const ref = entryRef(r);
    const ctx = digestContext(r);
    const g = otherGate(r);
    const crew = pointAt(terms, limitsOf(m), ref, terms.crewStop, terms.crewT2, ctx, g);
    const expired = marketExpired(r);
    const editable = isPending(r) && !expired;
    const b2 = target2Bounds(terms);
    return {
      decision_id: r.decisionId, proposal_digest: ctx.proposal_digest, mandate_revision: r.mandateRevision, environment: r.env,
      editable,
      not_editable_reason: editable ? null : r.auto ? 'This mandate authorizes the proposal: there is nothing to approve.' : expired ? 'The decision expired.' : 'This proposal is no longer pending.',
      quantity: terms.quantity, crew,
      bounds: { stop: boundsView(stopBounds(terms)), target2: b2 ? boundsView(b2) : null },
      points: editable ? grid(terms, limitsOf(m), ref, ctx, g) : [crew],
      computed_at: now(),
    };
  }

  type Override = { stop_trigger?: unknown; target2?: unknown; terms_digest?: unknown };
  /**
   * Your approval (A §4.3 check order): the existing status and expiry checks, then the override (approval_required,
   * on the grid, mandate revision, terms digest, blocking loss issue), then the gates on the effective terms; the plan
   * change is stored only when every check passed. An override equal to the crew point is no override.
   */
  function approve(r: RunRec, override?: Override | null) {
    if (r.answer === 'approve') {
      // other plan terms than the stored ones are not a replay (admission.rs: stop and target 2 compared, not the digest)
      const other = () => new Failure(409, 'CONFLICT', 'The decision was already approved with other plan terms.');
      if (override) {
        const crew = crewOf(r);
        const asked = centsOrNull(override.stop_trigger);
        const askedT2 = override.target2 === undefined || override.target2 === null ? crew.crewT2 : centsOrNull(override.target2);
        const a = r.amendment;
        const same = a ? a.stop === asked && a.t2 === askedT2 : crew.crewStop === asked && crew.crewT2 === askedT2;
        if (!same) throw other();
      } else if (r.amendment) throw other();
      return { replayed: true };
    }
    if (r.status === 'Declined' || r.answer === 'decline') throw new Failure(409, 'CONFLICT', 'This proposal is no longer pending.');
    if (!isPending(r)) throw new Failure(409, 'CONFLICT', 'This proposal is no longer pending.');
    if (marketExpired(r)) throw new Failure(410, 'EXPIRED', 'The decision expired before it was approved. No order was sent.');
    const m = mandate(r.mandateId);
    let point: PlanPoint | null = null;
    if (override) {
      // 8: only a decision that waits for a person can be changed
      if (r.auto) throw new Failure(422, 'VALIDATION', 'Only a proposal that needs your approval can be changed.', { violations: [{ field: 'plan_override', message: 'not allowed' }] });
      // 9: on the grid, no clamping
      const terms = crewOf(r);
      const stop = centsOrNull(override.stop_trigger);
      if (stop === null || !onGrid(stopBounds(terms), stop))
        throw new Failure(422, 'VALIDATION', 'The stop is not on the plan grid.', { violations: [{ field: 'plan_override.stop_trigger', message: 'off the grid' }] });
      const b2 = target2Bounds(terms);
      let t2: Cents | null = null;
      if (b2 === null) {
        if (override.target2 !== undefined && override.target2 !== null)
          throw new Failure(422, 'VALIDATION', 'This plan has no second target.', { violations: [{ field: 'plan_override.target2', message: 'must be null' }] });
      } else {
        // null or absent = the crew target
        t2 = override.target2 === undefined || override.target2 === null ? terms.crewT2 : centsOrNull(override.target2);
        if (t2 === null || !onGrid(b2, t2))
          throw new Failure(422, 'VALIDATION', 'Target 2 is not on the plan grid.', { violations: [{ field: 'plan_override.target2', message: 'off the grid' }] });
      }
      // 10: the mandate changed since the proposal
      if (m.revision !== r.mandateRevision) throw new Failure(409, 'REQUOTE_REQUIRED', 'The mandate changed. Requote the proposal.');
      // 11: the terms the person saw
      const fresh = pointAt(terms, limitsOf(m), entryRef(r), stop, t2, digestContext(r), otherGate(r));
      if (override.terms_digest !== fresh.terms_digest)
        throw new Failure(412, 'PRECONDITION_FAILED', 'The plan terms changed. Review the new numbers and approve again.', { current: fresh });
      // 12: a blocking loss issue refuses with the loss gate's fixed message
      const losses = fresh.issues.filter((i) => LOSS_CODES.includes(i.code));
      if (losses.length)
        throw new Failure(422, 'POLICY_REJECTED', LOSS_LIMIT_MESSAGE, {
          gate: 'LOSS_LIMIT', violations: losses.map((i) => ({ field: 'plan_override.stop_trigger', message: i.text })),
        });
      point = fresh.is_crew ? null : fresh;
    }
    // 13: every gate, on the effective terms
    const g = gate(m, r, undefined, point ? { plannedLoss: toCents(point.planned_loss), stressLoss: toCents(point.stress_loss) } : undefined);
    if (g) refuse(g);
    // 14: the plan change, only on the accept path
    if (point)
      r.amendment = {
        stop: toCents(point.stop_trigger), t2: point.target2 === null ? null : toCents(point.target2), plannedLoss: toCents(point.planned_loss),
        stressExit: toCents(point.stress_exit_price), stressLoss: toCents(point.stress_loss), digest: point.terms_digest, at: now(),
      };
    r.answer = 'approve';
    r.status = 'Accepted';
    r.bar = 11;
    r.paused = false;
    log(envLabel(r.env) + ' trace', `${r.id} · 10:10 ET · You approved the ${r.env} order`);
    // desk-api: a person's approval leaves one Execution row (crates/storage admission.rs)
    log('Execution', `${livePrefix(r.env)}${r.id} · Proposal approved by ${actor()}`);
    syncEvents(r);
    publish(r);
    return { replayed: false };
  }
  function decline(r: RunRec) {
    if (r.answer === 'decline') return { replayed: true };
    if (!isPending(r)) throw new Failure(409, 'CONFLICT', 'This proposal is no longer pending.');
    r.answer = 'decline';
    r.status = 'Declined';
    r.bar = 10;
    r.reason = 'You declined the proposal. No order was submitted and no cash was reserved.';
    log('Execution', `${r.id} · Proposal declined`);
    syncEvents(r);
    publish(r);
    return { replayed: false };
  }
  /** Sells every held share at the next bar's close; cancels a working entry. */
  function flatten(r: RunRec) {
    const h = holdings(r);
    const b = r.bar + 1;
    if (!h.shares || b > LAST_BAR) throw new Failure(409, 'CONFLICT', 'Nothing to flatten.');
    r.flat = { bar: b, qty: h.shares, price: closeAt(b), cancel: r.status === 'Partial fill' ? 24 : 0 };
    r.bar = b;
    r.status = 'Closed';
    minutes++;
    log('Execution', `${r.id} · ${clockAt(b)} ET · You flattened ${h.shares} shares`);
    syncEvents(r);
    publish(r);
  }
  /**
   * The pending model invoice is posted: the receipt turns final as a new revision and the run's stream carries
   * `receipt.published` with that revision (desk-api books it after the run closed; no other event moves the receipt).
   */
  function publishReceipt(r: RunRec) {
    r.receiptPending = false;
    r.receiptRevision = (r.receiptRevision ?? 1) + 1;
    const seq = r.events.length + 1;
    r.events.push({
      schema_version: 1, event_id: uuid(++ids), type: 'receipt.published', seq, tenant_id: TENANT_ID, account_id: ACCOUNT_ID[r.env], run_id: r.uuid,
      environment: r.env, parent_event_ids: [], correlation_id: r.uuid, producer: producer(r, 8),
      occurred_at: now(), recorded_at: now(), evidence_refs: [], summary: `Receipt revision ${r.receiptRevision} published`,
      payload: { revision: r.receiptRevision, status: 'final' }, tape: false,
    });
    save();
    hub.emit(r.uuid, 'trace', r.events.at(-1), seq);
  }
  /** `message`: the activity row (desk-api writes its own for a single cancel, crates/storage orders.rs) */
  function cancelWorking(r: RunRec, message = `${r.id} · Working order cancelled`) {
    r.cancelled = true;
    r.status = 'Declined';
    r.reason = 'You cancelled the working order before any fill.';
    log('Execution', message);
    syncEvents(r);
    publish(r);
  }
  const heldRun = (env: Env) => runsOf(env).find((r) => ['Partial fill', 'Open', 'Exiting'].includes(r.status) && holdings(r).shares > 0);

  // ---- live access --------------------------------------------------------------------------------------------
  const liveMandate = () => mandate(uuid(11));
  function liveStateView() {
    const lm = liveMandate();
    const proof = proofRuns();
    const net = proof.reduce((n, r) => n + receiptOf(r).net, 0);
    const b = live.broker;
    const failing = liveCheck();
    return {
      account_id: ACCOUNT_ID.live,
      operator_enabled: operatorEnabled,
      steps: [
        { key: 'broker', done: !!b, summary: b ? `${b.broker} · ${b.alias} · ${b.ref}` : null, broker: b?.broker ?? null, alias: b?.alias ?? null, ref: b?.ref ?? null },
        { key: 'paper_proof', done: proof.length >= 1, closed_trades: proof.length, net: fmt(net) },
        { key: 'limits', done: live.limitsSaved, capital: fmt(lm.capital), planned_loss: fmt(lm.loss), stress_limit: fmt(lm.stress), daily_loss: fmt(lm.dayLoss) },
        { key: 'authority', done: !!live.authority, authority: live.authority, expires_at: live.expiresAt, expiry_choice: live.expiryChoice },
        { key: 'unlock', done: live.unlocked, unlocked_at: live.unlocked ? live.unlockedAt : null },
      ],
      unlocked: live.unlocked,
      live_ready: failing === null,
      blocked_reason: failing ? failing.message : null,
      authority_expires_at: live.expiresAt,
      revoked_at: live.revoked ? live.revokedAt : null,
      // a live-access row with a broker choice, limits, authority or unlock exists (also after expiry)
      revocable: !!b || live.limitsSaved || !!live.authority || live.unlocked,
      revision: live.revision,
    };
  }
  /** Any change of broker, limits or authority drops a granted unlock: changed terms need a new GO LIVE. */
  function changed(what: string) {
    live.revision++;
    if (live.unlocked) {
      live.unlocked = false;
      log('Live', 'Live · Trading re-locked: ' + what + ' changed');
    }
    log('Live', 'Live · ' + what + ' saved');
  }
  function expiryFor(choice: 'session' | '7d' | '30d') {
    const t = NOW0 + minutes * MINUTE;
    return choice === 'session' ? '2026-11-20T21:00:00Z' : iso(t + (choice === '7d' ? 7 : 30) * 86_400_000);
  }

  // ---- model routing ------------------------------------------------------------------------------------------
  const metaOf = (model: string) => MODEL_META[model] ?? UNKNOWN_MODEL;
  const providerById = (id: string) => providers.find((p) => p.id === id);
  const FIELD_KEYS = ['provider', 'model', 'reason', 'output', 'cap', 'day', 'timeout', 'prompt', 'fallback', 'tools', 'rounds', 'retries', 'context', 'memory'];
  const fieldsOf = (x: any) => Object.fromEntries(FIELD_KEYS.map((k) => [k, x?.[k]]));
  const staged = (p: any) => p.draft ?? p.published;
  /** Stage `cfg` over a profile; a draft equal to the published fields is no draft. */
  function stage(p: any, cfg: any) {
    if (same(fieldsOf(cfg), fieldsOf(p.published))) {
      p.draft = null;
    } else p.draft = { ...cfg, rev: p.published.rev, digest: digest(++ids) };
    p.draft_tested = false;
  }
  function routingSummary(env: Env = 'paper') {
    const cfgs = profiles.map(staged);
    return {
      environment: env,
      // unknown models count with the neutral profile of the reference mock (5 cents)
      est_cost_per_run: fmt(cfgs.reduce((n, c) => n + metaOf(c.model)[3], 0)),
      illustrative: true,
      providers_in_use: new Set(cfgs.map((c) => c.provider)).size,
      deep_agents: cfgs.filter((c) => metaOf(c.model)[1] >= 4).length,
      staged: profiles.filter((p) => p.draft).length,
    };
  }

  // ---- persistence (sessionStorage; money is already strings or integer cents) -----------------------------------
  const storage = (): Storage | undefined => {
    try {
      return options.persist ? globalThis.sessionStorage : undefined;
    } catch {
      return undefined;
    }
  };
  function save() {
    const store = storage();
    if (!store || !options.persist) return;
    try {
      store.setItem(
        options.persist,
        JSON.stringify({
          ids, minutes, accounts, guards, mandates, preferences, activity, evaluations, connections, strategies, providers, profiles, live, universes, feeds,
          runs: runs.map((r) => ({ ...r, emitted: [...r.emitted] })),
        }),
      );
    } catch {
      // storage full or unavailable: the world then lasts for the page only
    }
  }
  function restore() {
    const store = storage();
    const raw = store && options.persist ? store.getItem(options.persist) : null;
    if (!raw) return;
    try {
      const d = JSON.parse(raw);
      ids = d.ids;
      minutes = d.minutes;
      for (const env of ['paper', 'live'] as const) {
        Object.assign(accounts[env], d.accounts[env]);
        Object.assign(guards[env], d.guards[env]);
      }
      const swap = (target: any[], next: any[]) => void target.splice(0, target.length, ...next);
      swap(mandates, d.mandates);
      swap(activity, d.activity);
      swap(evaluations, d.evaluations);
      swap(connections, d.connections);
      swap(strategies, d.strategies);
      swap(providers, d.providers);
      swap(profiles, d.profiles);
      swap(runs, d.runs.map((r: any) => ({ ...r, rows: r.rows ?? [], emitted: new Set<string>(r.emitted) })));
      Object.assign(live, d.live);
      Object.assign(universes, d.universes ?? {});
      Object.assign(feeds, d.feeds ?? {});
      preferences = d.preferences;
    } catch {
      // unreadable state: keep the fresh world
    }
  }
  restore();

  // ---- auto pace (dev server) -----------------------------------------------------------------------------------
  const TICK = 100;
  const timer = options.autoPace
    ? setInterval(() => {
        for (const r of runs) {
          if (r.paused || TERMINAL.includes(r.status) || isPending(r)) continue;
          r.elapsed += TICK;
          if (r.elapsed < 1250 / r.speed) continue;
          r.elapsed = 0;
          advance(r, r.bar + 1);
        }
        save();
      }, TICK)
    : undefined;

  return {
    base, now, log, save, actor, livePrefix, publishReceipt, ids: () => ++ids, operatorEnabled,
    accounts, guards, mandates, runs, activity, evaluations, connections, strategies, providers, profiles, live, hub, universes, feeds, universeOf, feedOf, bookConnection, marketSymbols,
    get preferences() { return preferences; },
    set preferences(v: any) { preferences = v; },
    find, findIn, runsOf, mandate, envOfAccount, envLabel, isPending, eventsFor, fillsFor, holdings, markPnl, receiptOf, laneData, spendAt,
    crewStates, economics, liveReady, liveCheck, gate, refuse, runView, clockView, eventView, symbolText, marketExpired, publish, tick, advance, newRun, approve, decline, flatten, cancelWorking,
    heldRun, exitCheck, liveStateView, liveMandate, changed, expiryFor, metaOf, providerById, staged, stage, routingSummary, refreshAssigned, pinsNow,
    protectedGuards: PROTECTED_GUARDS, closeAt, publishedOf,
    fixture, targetFills, closes, bars, versionsOf, runnableFixtures, strategyOf, hasFinalTarget, versionText, crewOf, effectiveOf, t2Exit, entryRef,
    proposalDigest, planGrid, envText,
    dispose() {
      clearInterval(timer);
      hub.closeAll();
    },
  };
}
export type World = ReturnType<typeof createWorld>;
export { BARS };
