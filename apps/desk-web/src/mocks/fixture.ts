/**
 * The Ennead KITE fixture, copied from docs/design/ennead-reference.html (prices, EV, laneData, MODEL_META,
 * ROUTE_PRESETS, GUARDS, candidates). Prices are strings; every sum happens on integer cents in `world.ts`.
 */
import { fmt, toCents, type Cents } from './money';

export const LAST_BAR = 23;
export const BAR_COUNT = 24;

const CLOSES = [
  '49.62', '49.66', '49.59', '49.70', '49.65', '49.73', '49.69', '49.78', '49.84', '49.80', '49.88', '49.96',
  '50.00', '50.05', '50.19', '50.13', '50.31', '50.47', '50.61', '50.76', '50.80', '50.72', '50.59', '50.60',
];
const HI = [4, 6, 3];
const LO = [4, 2, 5];

export interface Bar {
  bar: number;
  open: string;
  high: string;
  low: string;
  close: string;
}
export const CLOSE_CENTS: Cents[] = CLOSES.map(toCents);
export const OPEN0_CENTS = toCents('49.65');
/** One-minute candles from closes: each opens at the previous close; highs and lows follow the fixture's offsets. */
export function barsFrom(closes: Cents[]): Bar[] {
  return closes.map((close, i) => {
    const open = closes[i - 1] ?? OPEN0_CENTS;
    const f = fmt;
    return {
      bar: i,
      open: f(open),
      close: f(close),
      high: f(Math.max(open, close) + HI[i % 3]!),
      low: f(Math.min(open, close) - LO[i % 3]!),
    };
  });
}
export const BARS: Bar[] = barsFrom(CLOSE_CENTS);
/**
 * `WorldOptions.targetFills` (A §7): from bar 21 the closes become 51.14, 51.18, 51.05, so Target 2 (51.10) triggers on
 * the bar-21 close (the scale-out filled at bar 20) and the last 15 shares fill at the bar-22 close, 51.18.
 */
export const TARGET_FILL_CLOSE_CENTS: Cents[] = [...CLOSE_CENTS.slice(0, 21), ...['51.14', '51.18', '51.05'].map(toCents)];

/** The two session fixtures the mock world runs (A §4.1): `earnings-session` (@3, no final target) and its Target 2 sibling. */
export type FixtureSlug = 'earnings-session' | 'earnings-session-t2';
export const T2_FIXTURE: FixtureSlug = 'earnings-session-t2';
/** The final target of `event-continuation@5` (and of market @6 at the 50.03 anchor), in cents. */
export const FINAL_TARGET_CENTS: Cents = toCents('51.10');
/** The runner-up's recorded reason (`proposal_extras.runner_up.note`, the session fixture's candidate copy for ORLN). */
export const RUNNER_UP_NOTE = 'its breakout was confirmed, but the conservative payoff was smaller';

export const ROLE_KEYS = [
  'coordinator',
  'news_analyst',
  'technical_analyst',
  'quant_researcher',
  'strategy_selector',
  'challenger',
  'portfolio_planner',
  'position_monitor',
  'outcome_reviewer',
] as const;
export const ROLE_NAMES = [
  'Coordinator', 'News analyst', 'Technical analyst', 'Quant researcher', 'Strategy selector',
  'Challenger', 'Portfolio planner', 'Position monitor', 'Outcome reviewer',
];
export const SHORT_ROLE = ['Coordinator', 'News', 'Technical', 'Quant', 'Selector', 'Challenger', 'Planner', 'Monitor', 'Reviewer'];
export const DUTIES = [
  'Schedules bounded evidence collection',
  'Validates release timing and novelty',
  'Measures price trend and liquidity',
  'Estimates payoff and downside',
  'Ranks eligible strategy versions',
  'Challenges assumptions and stale evidence',
  'Builds a sized proposal',
  'Tracks fills and exit conditions',
  'Reconciles outcomes and costs',
];
export const ALLOWED_TOOLS = [
  ['snapshot.read', 'run.plan'], ['news.read', 'source.resolve'], ['features.read', 'quotes.read'],
  ['scenario.evaluate', 'model.read'], ['strategy.read', 'scores.read'], ['evidence.read', 'scenario.evaluate'],
  ['risk.preview', 'account.read'], ['position.read', 'exits.read'], ['ledger.read', 'usage.read'],
];
/** attributed model cost per role, in cents (sum 0.84) */
export const ROLE_COST: Cents[] = [5, 13, 7, 14, 6, 15, 7, 10, 7];
export const ROLE_TOKENS: [number, number][] = [
  [420, 95], [1360, 210], [680, 80], [1120, 230], [750, 120], [1480, 305], [720, 190], [830, 135], [650, 175],
];

export interface EvRow {
  bar: number;
  role: number;
  kind: string;
  title: string;
  detail: string;
  qty: number;
  /** decimal string, "0" when the row is not a fill */
  price: string;
}
const ev = (bar: number, role: number, kind: string, title: string, detail: string, qty = 0, price = '0'): EvRow => ({
  bar, role, kind, title, detail, qty, price,
});
export const EV: EvRow[] = [
  ev(2, 0, 'Observe', 'Snapshot pinned', 'Pinned the one-minute KITE tape, the mandate and each agent’s profile revision for this run.'),
  ev(4, 1, 'Observe', 'Release verified', 'Two syndicated headlines point to the same issuer release. Counted once, not twice.'),
  ev(6, 2, 'Observe', 'Spread checked', 'Spread is 8 bp, inside the 15 bp entry ceiling. Trailing volume clears the strategy gate.'),
  ev(7, 3, 'Observe', 'Downside estimated', 'Lower bound on mean payoff is $7.20. Estimated tail loss is $36.00.'),
  ev(8, 4, 'Decision', 'Strategy selected', 'Event continuation v3 scored 18 bp. Range breakout v2 was the runner-up at 6 bp.'),
  ev(9, 5, 'Dissent', 'Gap risk challenged', 'A stop can fill well below its trigger. A gap to $48.90 would lose $46.60, close to the $55 stress limit.'),
  ev(10, 6, 'Plan', 'Plan v1 proposed', 'Buy up to 40 shares at a $50.05 limit. Stop $49.50. Sell 25 at $50.75 and the rest at $51.10. Out by 10:30.'),
  ev(11, -1, 'Order', 'Entry submitted', 'Paper gateway accepted a limit order for 40 shares. No shares are held until a fill arrives.'),
  ev(12, -1, 'Buy', 'Entry partially filled', '16 shares bought at $50.00. 24 shares are still working.', 16, '50.00'),
  ev(13, -1, 'Buy', 'Entry completed', '24 shares bought at $50.05. Position is 40 shares at an average of $50.03.', 24, '50.05'),
  ev(15, 7, 'Observe', 'Position under watch', 'Entry basis is $2,001.20. Comparing each close with the target and stop rules.'),
  ev(19, 7, 'Decision', 'Target 1 reached', 'The close reached the $50.75 scale-out level. Submitted a paper sell for 25 shares.'),
  ev(20, -1, 'Sell', 'Target 1 filled', '25 shares sold at $50.80. 15 shares remain.', -25, '50.80'),
  ev(20, 6, 'Plan', 'Plan v2', 'Stop raised from $49.50 to $50.60 after the scale-out. The last 15 shares can no longer lose money.'),
  ev(20, 5, 'Dissent', 'Tight stop challenged', '$50.60 sits inside the last two candles’ range. Normal noise could trigger it early.'),
  ev(21, 7, 'Observe', 'Momentum fading', 'A lower close after the scale-out on lighter volume. Holding with the raised stop.'),
  ev(22, 7, 'Decision', 'Stop triggered', 'The close of $50.59 crossed the $50.60 stop. Submitted an exit for the remaining 15 shares.'),
  ev(23, -1, 'Sell', 'Position closed', '15 shares sold at $50.60. The paper account is flat.', -15, '50.60'),
  ev(23, 8, 'Review', 'Receipt reconciled', 'Gross gain $27.80. Fees $0.40, model costs $0.84 and other costs $0.16 leave $26.40.'),
];

export type SegKind = 'think' | 'tool' | 'wait' | 'answer';
export type Seg = [start: number, end: number, kind: SegKind];
export const LANE_DEFS: Seg[][] = [
  [[1, 2, 'tool'], [2, 3, 'think']],
  [[3, 4, 'tool'], [4, 5, 'think']],
  [[5, 6, 'tool'], [6, 7, 'think']],
  [[6, 7, 'tool'], [7, 8, 'think']],
  [[7, 8, 'think'], [8, 9, 'tool']],
  [[8, 9, 'think'], [9, 10, 'tool'], [19, 20, 'think']],
  [[9, 10, 'think'], [10, 11, 'tool'], [20, 21, 'tool']],
  [[14, 15, 'think'], [15, 16, 'tool'], [18, 19, 'think'], [19, 20, 'tool'], [21, 22, 'think'], [22, 23, 'tool']],
  [[23, 24, 'think']],
];
/** `done` bars; the 99 placeholders become the end bar of an ended run */
export const LANE_DONE = [99, 5, 7, 8, 9, 99, 99, 99, 99];
export const GATEWAY_SEGS: Seg[] = [[11, 12, 'tool'], [12, 13, 'tool'], [13, 14, 'tool'], [20, 21, 'tool'], [23, 24, 'tool']];

export interface CandidateRow {
  sym: string;
  name: string;
  strategy: string;
  version: number;
  strategy_version: string;
  instrument_id: string;
  score: string | null;
  edge: string | null;
  tail: string | null;
  ev_net: string | null;
  state: 'Eligible' | 'Skipped';
  rejection_code: string | null;
  valid_until: string;
  why: string;
  alts: [name: string, bp: string | null, reason: string][];
}
export const CANDIDATES: CandidateRow[] = [
  {
    sym: 'KITE', name: 'Kite Systems', strategy: 'Event continuation', version: 3, strategy_version: 'event-continuation@3',
    instrument_id: 'SYN:KITE', score: '18.00', edge: '7.20', tail: '36.00', ev_net: '12.80', state: 'Eligible', rejection_code: null,
    valid_until: 'Until 10:15 ET', why: 'A confirmed issuer release and an executable spread cleared the strategy gates.',
    alts: [['Range breakout v2', '4.00', 'Lower conservative payoff on the same horizon.'], ['Trend following v4', '-3.00', 'Tail-loss penalty exceeds the payoff lower bound.']],
  },
  {
    sym: 'ORLN', name: 'Orlin Networks', strategy: 'Range breakout', version: 2, strategy_version: 'range-breakout@2',
    instrument_id: 'SYN:ORLN', score: '6.00', edge: '4.20', tail: '30.00', ev_net: '9.10', state: 'Eligible', rejection_code: null,
    valid_until: 'Until 10:20 ET', why: 'Volume confirmed the breakout. A smaller conservative payoff places it second.',
    alts: [['Event continuation v3', null, 'No qualifying issuer event.']],
  },
  {
    sym: 'VLTA', name: 'Volta Instruments', strategy: 'Trend following', version: 4, strategy_version: 'trend-following@4',
    instrument_id: 'SYN:VLTA', score: '-2.00', edge: '2.80', tail: '32.00', ev_net: '8.60', state: 'Skipped', rejection_code: 'SCORE_NOT_POSITIVE',
    valid_until: 'Next check 10:30 ET', why: 'Tail-loss penalty exceeds the lower bound on mean payoff.', alts: [],
  },
  {
    sym: 'MRDN', name: 'Meridian Labs', strategy: 'Event continuation', version: 3, strategy_version: 'event-continuation@3',
    instrument_id: 'SYN:MRDN', score: null, edge: null, tail: null, ev_net: null, state: 'Skipped', rejection_code: 'SPREAD_LIMIT',
    valid_until: 'Next quote', why: 'Observed spread of 24 bp exceeds the 15 bp mandate limit.', alts: [],
  },
];

/** [tier, depth, speed, cost per call in cents] */
export const MODEL_META: Record<string, [string, number, number, Cents]> = {
  'openai-reasoning-demo': ['Deep', 5, 2, 14],
  'openai-fast-demo': ['Fast', 2, 5, 2],
  'claude-adaptive-demo': ['Deep', 5, 3, 13],
  'claude-swift-demo': ['Fast', 3, 5, 3],
  'gemini-thinking-demo': ['Balanced', 4, 3, 7],
  'gemini-flash-demo': ['Fast', 2, 5, 1],
  'router-model-demo': ['Balanced', 3, 3, 6],
  'local-research-demo': ['Local', 2, 3, 0],
  'groq-reasoning-demo': ['Fast', 3, 5, 2],
};
export const UNKNOWN_MODEL: [string, number, number, Cents] = ['Custom', 3, 3, 5];

export const PROVIDER_CATALOG: Record<string, { models: string[]; endpoint: string; reasoning: string }> = {
  OpenAI: { models: ['openai-reasoning-demo', 'openai-fast-demo'], endpoint: 'https://api.openai.com/v1', reasoning: 'effort' },
  Anthropic: { models: ['claude-adaptive-demo', 'claude-swift-demo'], endpoint: 'https://api.anthropic.com', reasoning: 'adaptive' },
  Google: { models: ['gemini-thinking-demo', 'gemini-flash-demo'], endpoint: 'https://generativelanguage.googleapis.com', reasoning: 'tokens' },
  OpenRouter: { models: ['router-model-demo'], endpoint: 'https://openrouter.ai/api/v1', reasoning: 'effort' },
  Ollama: { models: ['local-research-demo'], endpoint: 'http://localhost:11434', reasoning: 'toggle' },
  Groq: { models: ['groq-reasoning-demo'], endpoint: 'https://api.groq.com/openai/v1', reasoning: 'effort' },
};
/** provider index (insertion order of PROVIDER_CATALOG) per role */
export const ROLE_PROVIDER = [0, 1, 4, 2, 0, 3, 0, 4, 5];

export const PRESETS: { key: string; label: string; description: string; picks: [number, number][] }[] = [
  {
    key: 'balanced', label: 'Balanced', description: 'The default mix: deep models where judgement matters, quick ones for checks.',
    picks: [[0, 0], [1, 0], [4, 0], [2, 0], [0, 0], [3, 0], [0, 0], [4, 0], [5, 0]],
  },
  {
    key: 'frugal', label: 'Frugal', description: 'Fast, low-cost models everywhere. Good for wide scans and replays.',
    picks: [[0, 1], [2, 1], [5, 0], [2, 1], [0, 1], [1, 1], [0, 1], [5, 0], [2, 1]],
  },
  {
    key: 'deep', label: 'Deep thinkers', description: 'Maximum reasoning on analysis, challenge and planning. Slower and costlier.',
    picks: [[0, 0], [1, 0], [2, 0], [0, 0], [1, 0], [1, 0], [0, 0], [2, 0], [1, 1]],
  },
];

export const GUARD_KEYS = ['daily_loss', 'stale_data', 'agent_timeout', 'uncovered', 'authority_expiry'] as const;
export type GuardKey = (typeof GUARD_KEYS)[number];
/** cannot be switched off in the live book (mapping §2 B3) */
export const PROTECTED_GUARDS: GuardKey[] = ['stale_data', 'uncovered', 'authority_expiry'];

export const MARKET_OPEN_CASH = { paper: '25884.60', live: '5000.00' } as const;

/**
 * The one float in the mock server: the made-up (illustrative) equity series is a sum of sines like the reference
 * mock's `eqSeries`, rounded to whole cents here. It is a shape, not a balance: the series is re-based on the real
 * end equity (integer cents) by the handler.
 */
export function equityMoveCents(i: number, slopePerDay: number): Cents {
  const dollars = Math.sin(i * 1.4) * 70 + Math.cos(i * 0.46) * 85 + Math.sin(i * 2.2) * 35 + i * slopePerDay;
  return Math.round(dollars * 100);
}
