/**
 * Real desk (docs/superpowers/specs/2026-12-02-real-desk-design.md 6.1, 7.1): `getDeskStatus`, `getDiscovery`,
 * `putDiscovery`, `putMandateDiscovery` on the contract's shape. The mock is a demo workspace (fixture session, a run),
 * so the status says `workspace_kind: 'demo'` and no scan has run; every figure is a string written here (the browser
 * never computes one). Package F2 owns this file from here on.
 *
 * A real workspace (tests only): `makeReal(mock)` overrides the summary, the candidates, the desk status and the
 * discovery read. It is an override rather than a URL switch because the summary and the candidates belong to `desk.ts`.
 */
import type { Schemas } from '../../api/client';
import type { DeskStatus, DiscoveryScanSummary } from '../../api/types';
import { Failure } from '../failure';
import type { Handler, World } from '../world';
import { book } from './book';

const SYMBOL = /^[A-Z]{1,5}([.][A-Z]{1,2})?$/;

const DEFAULT_POLICY = {
  enabled: true,
  min_price: '5.00',
  min_dollar_volume: '2000000.00',
  max_spread_bp: '10',
  max_watch: 20,
  max_new_per_day: 5,
  use_screener: true,
  pins: [] as string[],
  excludes: [] as string[],
};

const REAL_SCAN: DiscoveryScanSummary = {
  scan_id: '00000000-0000-4000-8000-00000000d15c',
  session_date: '2026-11-20',
  policy_revision: 1,
  source_status: { base: 'ok', screener: 'ok', agent: 'none' },
  considered: 45,
  passed_filter: 20,
  calibrated: 20,
  with_edge: 2,
  digest: 'sha256:' + 'd'.repeat(64),
  finished_at: '2026-11-20T13:50:00Z',
};

/** `getAccountSummary` of a real workspace: merge into the served summary. */
export const REAL_SUMMARY_PATCH = { workspace_kind: 'real' } as const;

const pair = (score: string | null, state: string, rejection_code: string | null) => ({
  strategy_version: 'event-continuation@6',
  strategy: 'Event continuation',
  score,
  state,
  rejection_code,
  edge: null,
  tail: null,
  note: 'expected, after costs, from history',
});

/** `getLatestOpportunities` of a real workspace: the newest discovery scan (strings for every number). */
export const REAL_OPPORTUNITIES: Schemas['Opportunities'] = {
  run_id: null,
  display_id: null,
  as_of: '2026-11-20T13:50:00Z',
  last_evaluation_at: '2026-11-20T13:50:00Z',
  next_trigger: 'Next scheduled bar close',
  source: 'discovery',
  items: ([
    ['AAPL', 'Apple Inc.', '6.4', '3.10', '-9.80', 'Eligible', null, 1],
    ['MSFT', 'Microsoft Corporation', '2.1', '1.05', '-11.20', 'Eligible', null, 2],
    ['NVDA', 'NVIDIA Corporation', '-1.5', '-0.40', '-14.60', 'Skipped', 'LOWER_BOUND_NOT_POSITIVE', 3],
    ['PLTR', 'Palantir Technologies Inc.', null, null, null, 'Skipped', 'SPREAD_WIDE', 4],
  ] as [string, string, string | null, string | null, string | null, 'Eligible' | 'Skipped', string | null, number][]).map(([sym, name, score, edge, tail, state, reason_code, rank]) => ({
    instrument_id: sym,
    sym,
    name,
    strategy: 'Event continuation',
    strategy_version: 'event-continuation@6',
    v: 6,
    score,
    edge,
    tail,
    ev_net: edge,
    state,
    why: reason_code ? 'Skipped by the scan.' : 'Calibrated on its own history; expected, after costs, from history.',
    rejection_code: reason_code,
    reason_code,
    candidate_rank: rank,
    valid_until: reason_code ? null : 'Until 16:00 ET',
    pairs: score == null ? [] : [pair(score, state, reason_code)],
  })),
};

/** `getDeskStatus` of a real workspace: a finished scan, two watched symbols, review authority. */
export const REAL_DESK_STATUS: DeskStatus = {
  workspace_kind: 'real',
  stage: 'WATCHING',
  stage_reason: null,
  market: { session: 'open', opens_at: null, closes_at: '2026-11-20T21:00:00Z', session_date: '2026-11-20' },
  feed: { state: 'ok', age_ms: 900, kinds: [] },
  discovery: {
    enabled: true,
    phase: 'done',
    total: 20,
    done: 20,
    session_date: REAL_SCAN.session_date,
    last_scan_at: REAL_SCAN.finished_at,
    considered: REAL_SCAN.considered,
    passed_filter: REAL_SCAN.passed_filter,
    calibrated: REAL_SCAN.calibrated,
    with_edge: REAL_SCAN.with_edge,
    source_status: REAL_SCAN.source_status,
    next_scan_at: '2026-11-21T13:45:00Z',
  },
  watching: [
    { symbol: 'AAPL', strategy_version_id: 'event-continuation@6', strategy_name: 'Event continuation', score_bp: '6.4', valid_until: '2026-11-20T21:00:00Z' },
    { symbol: 'MSFT', strategy_version_id: 'event-continuation@6', strategy_name: 'Event continuation', score_bp: '2.1', valid_until: '2026-11-20T21:00:00Z' },
  ],
  lifecycle: null,
  autonomy: { authority: 'review', scan_mode: 'paper', live_mode: 'off', live_sessions_traded: 1, live_sessions_recommended: 3 },
  as_of: '2026-11-20T15:10:00Z',
};

/** Tests: turn a mock into a real workspace (summary, candidates, desk status and the discovery scan). */
export function makeReal(mock: { override: (operation: any, change: (body: any) => any) => void }): void {
  mock.override('getAccountSummary', (b) => ({ ...b, ...REAL_SUMMARY_PATCH }));
  mock.override('getLatestOpportunities', () => REAL_OPPORTUNITIES);
  mock.override('getDeskStatus', (b) => ({ ...REAL_DESK_STATUS, as_of: b.as_of }));
  mock.override('getDiscovery', (b) => ({ ...b, scan: REAL_SCAN }));
  // the demo's passed-on rows (rustDesign) are demo data: a real workspace's come from its own scans
  mock.override('listSelectionFunnel', () => ({ items: [], next_cursor: null }));
  mock.override('listMissedOpportunities', () => ({ items: [], next_cursor: null }));
}

export function discovery(w: World): Record<string, Handler> {
  const policies = new Map<string, { policy: typeof DEFAULT_POLICY; revision: number }>();
  const follows = new Map<string, boolean>();
  const connection = (id: string) => {
    const c = w.connections.find((x) => x.connection_id === id);
    if (!c) throw new Failure(404, 'NOT_FOUND', 'Connection not found.');
    return c;
  };
  const view = (id: string) => {
    const held = policies.get(id) ?? { policy: DEFAULT_POLICY, revision: 0 };
    return { connection_id: id, policy: { ...held.policy }, revision: held.revision, scan: null };
  };
  return {
    getDeskStatus: (p) => {
      w.envOfAccount(p.accountId!);
      return {
        workspace_kind: 'demo',
        stage: 'SCAN_PENDING',
        stage_reason: 'DEMO_WORKSPACE',
        market: { session: 'closed', opens_at: null, closes_at: null, session_date: null },
        feed: { state: 'off', age_ms: null, kinds: [] },
        discovery: {
          enabled: false,
          phase: 'idle',
          total: 0,
          done: 0,
          session_date: null,
          last_scan_at: null,
          considered: 0,
          passed_filter: 0,
          calibrated: 0,
          with_edge: 0,
          source_status: {},
          next_scan_at: null,
        },
        watching: [],
        lifecycle: null,
        autonomy: { authority: null, scan_mode: 'off', live_mode: 'off', live_sessions_traded: 0, live_sessions_recommended: 3 },
        as_of: w.now(),
      };
    },
    getDiscovery: (p) => view(connection(p.connectionId!).connection_id),
    putDiscovery: (p, body) => {
      const id = connection(p.connectionId!).connection_id;
      const bad = (field: string, message: string) => {
        throw new Failure(422, 'VALIDATION', message, { violations: [{ field, message }] });
      };
      if (!Number.isInteger(body?.max_watch) || body.max_watch < 1 || body.max_watch > 50) bad('max_watch', 'max_watch must be 1 to 50.');
      for (const field of ['pins', 'excludes'] as const)
        if (!Array.isArray(body?.[field]) || body[field].some((s: unknown) => typeof s !== 'string' || !SYMBOL.test(s)))
          bad(field, `${field} must be venue symbols.`);
      const revision = (policies.get(id)?.revision ?? 0) + 1;
      policies.set(id, { policy: { ...DEFAULT_POLICY, ...body }, revision });
      w.log('Broker', 'Discovery rules saved');
      return view(id);
    },
    putMandateDiscovery: (p, body, headers) => {
      if (typeof body?.follow_discovery !== 'boolean')
        throw new Failure(422, 'VALIDATION', 'follow_discovery must be true or false.', { violations: [{ field: 'follow_discovery', message: 'required' }] });
      const mandate = book(w).getMandate!(p, undefined, headers) as Record<string, unknown>;
      follows.set(p.mandateId!, body.follow_discovery);
      w.log('Workspace', body.follow_discovery ? "Mandate trades the crew's shortlist" : "Mandate no longer trades the crew's shortlist");
      return { ...mandate, follow_discovery: body.follow_discovery };
    },
  };
}
