/**
 * Rust design rebuild (docs/superpowers/plans/2026-12-04-rust-design-rebuild.md): the selection funnel, missed
 * opportunities and operator position commands. The demo paper account has a few funnel rows and one missed entry, all
 * on symbols the ranked candidates already list (VLTA, MRDN skipped; KITE qualified; ORLN held back earlier), so the
 * Opportunities screen stays the reference's exactly. It holds no position, so a command names an unknown episode.
 */
import { Failure } from '../failure';
import { ACCOUNT_ID, type Handler, type World } from '../world';

const MANDATE_ID = '00000000-0000-4000-8000-00000000f001';
const digest = 'sha256:' + '0'.repeat(64);

const funnelRow = (symbol: string, bar: number, qualified: boolean, reason_code: string | null, code: string | null) => ({
  mandate_id: MANDATE_ID,
  account_id: ACCOUNT_ID.paper,
  environment: 'paper',
  symbol,
  session_date: '2026-11-20',
  bar,
  scan_key: `scan:2026-11-20:${bar}`,
  qualified,
  reason_code,
  pairs: [{ strategy_version: 'event-continuation@6', code }],
  inputs: {},
  codes_digest: digest,
  run_id: null,
  as_of: `2026-11-20T15:0${bar % 10}:00Z`,
});

const FUNNEL = [
  funnelRow('KITE', 8, true, null, null),
  funnelRow('VLTA', 8, false, 'NO_POSITIVE_SCORE', 'NO_POSITIVE_SCORE'),
  funnelRow('MRDN', 8, false, 'SPREAD_WIDE', 'SPREAD_WIDE'),
];

const MISSED = [
  {
    intent_id: '00000000-0000-4000-8000-00000000f101',
    run_id: '00000000-0000-4000-8000-00000000f102',
    decision_id: '00000000-0000-4000-8000-00000000f103',
    account_id: ACCOUNT_ID.paper,
    environment: 'paper',
    symbol: 'ORLN',
    code: 'SKIPPED_PRICE',
    entry_cap: '50.02',
    max_slippage_bp: '10',
    bid: '50.08',
    ask: '50.10',
    quote_at: '2026-11-20T15:04:00Z',
    refusals: 3,
    at: '2026-11-20T15:05:00Z',
  },
];

const NO_OUTCOMES = {
  mandate_id: null,
  closed_positions: 0,
  wins: 0,
  net: '0.00',
  win_rate: null,
  win_rate_lower_bound: null,
  above_half: null,
  eligible: 0,
  filled: 0,
  abstained: 0,
  fill_rate: null,
  abstention_rate: null,
  net_per_opportunity: null,
};

export function rustDesign(w: World): Record<string, Handler> {
  const paper = (p: Record<string, string>) => w.envOfAccount(p.accountId!) === 'paper';
  return {
    listSelectionFunnel: (p) => ({ items: paper(p) ? FUNNEL : [], next_cursor: null }),
    listMissedOpportunities: (p) => ({ items: paper(p) ? MISSED : [], next_cursor: null }),
    // The demo world has closed no position: every ratio is null (no zero-division), as the server answers.
    getOutcomes: (p) => ({
      environment: w.envOfAccount(p.accountId!),
      z_one_sided: '1.64485363',
      total: NO_OUTCOMES,
      by_mandate: [],
    }),
    listOperatorCommands: () => ({ items: [] }),
    submitOperatorCommand: () => {
      throw new Failure(404, 'NOT_FOUND', 'No such position.');
    },
  };
}
