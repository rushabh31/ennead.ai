/**
 * Ask fixtures typed from A's generated contract types, with the reference mock's values (R-1042, KITE, 40 shares,
 * crew stop 49.50, planned loss 24.80, gap 46.60). The grid is built with integer cents (test data only).
 */
import type { Schemas } from '../../api/client';
import type { AskData, AskRun, PlanOptions, PlanPoint } from '../../shell/ask/data';
import type { AskContext } from '../../shell/ask/router';

/** the reference mock's candidates (`candidates`) and current run */
export const CTX: AskContext = {
  symbol: 'KITE',
  candidates: [
    { sym: 'KITE', name: 'Kite Systems' },
    { sym: 'ORLN', name: 'Orlin Networks' },
    { sym: 'VLTA', name: 'Volta Instruments' },
    { sym: 'MRDN', name: 'Meridian Labs' },
  ],
};

const fmt = (cents: number): string => (cents < 0 ? '-' : '') + Math.floor(Math.abs(cents) / 100) + '.' + String(Math.abs(cents) % 100).padStart(2, '0');

export const RUN: AskRun = { run_id: 'run-1042', display_id: 'R-1042', status: 'Review ready', symbol: 'KITE', run_source: 'fixture' };

const STOPS = Array.from({ length: 13 }, (_, i) => 4935 + 5 * i); // 49.35 … 49.95
const T2S = Array.from({ length: 8 }, (_, i) => 5090 + 5 * i); // 50.90 … 51.25
const CREW_STOP = 4950;
const CREW_T2 = 5110;

export function point(stop: number, t2: number | null, issues: Schemas['PlanIssue'][] = []): PlanPoint {
  const rewardT2 = t2 === null ? null : 1605 + 20 * (t2 - CREW_T2);
  return {
    stop_trigger: fmt(stop),
    target2: t2 === null ? null : fmt(t2),
    planned_loss: fmt(2480 + 40 * (CREW_STOP - stop)),
    stress_exit_price: fmt(stop - 60),
    stress_loss: fmt(4660 + 40 * (CREW_STOP - stop)),
    reward_target1: '18.00',
    reward_target2: rewardT2 === null ? null : fmt(rewardT2),
    reward_rest: rewardT2 === null ? null : fmt(rewardT2),
    rest_kind: t2 === null ? 'trailing_exit' : 'target2',
    reward_total: fmt(1800 + (rewardT2 ?? 0)),
    risk_reward: '1.4',
    risk_reward_label: '1.4 to 1',
    issues,
    blocking: issues.some((x) => x.blocking),
    is_crew: stop === CREW_STOP && (t2 === null || t2 === CREW_T2),
    terms_digest: 'sha256:' + stop + '-' + t2,
  };
}

export function planOptions(over: Partial<PlanOptions> = {}, withT2 = true): PlanOptions {
  const points = STOPS.flatMap((s) => (withT2 ? T2S.map((t) => point(s, t)) : [point(s, null)]));
  return {
    decision_id: 'dec-1042',
    proposal_digest: 'sha256:proposal',
    mandate_revision: 1,
    environment: 'paper',
    editable: true,
    not_editable_reason: null,
    quantity: 40,
    crew: point(CREW_STOP, withT2 ? CREW_T2 : null),
    bounds: { stop: { min: '49.35', max: '49.95', step: '0.05' }, target2: withT2 ? { min: '50.90', max: '51.25', step: '0.05' } : null },
    points,
    computed_at: '2026-11-20T15:10:00Z',
    ...over,
  };
}

export const base = (over: Partial<AskData> = {}): AskData => ({ env: 'paper', run: RUN, pending: true, ...over });

export function card(over: Partial<Schemas['EvidenceCard']>): Schemas['EvidenceCard'] {
  return {
    number: 1,
    ref: 'E-11@1',
    section: 'why',
    type: 'News',
    role: 1,
    bar: 2,
    event_seqs: [3],
    seen_at_label: '09:58:12',
    title: '',
    body: '',
    source_label: 'Issuer newsroom',
    verification: 'synthetic_issuer_release',
    facts: [],
    untrusted: false,
    syndicated_of: null,
    correction_of: null,
    ...over,
  };
}

/** the reference's why cards (and their source lines as the reference prints them) plus 11 other cards: 15 in all */
export function evidence(runSource: 'fixture' | 'market' = 'fixture'): { evidence: Schemas['RunEvidence']; sourceLines: string[] } {
  const why = [
    card({ ref: 'E-11', title: 'Kite Systems raises full-year revenue outlook after early contract renewal', seen_at_label: '09:58:12' }),
    card({ ref: 'E-12', title: 'Kite Systems lifts outlook on contract renewal', seen_at_label: '09:58:40', verification: 'syndication' }),
    card({ ref: 'E-13', title: 'KITE boosts FY guidance; shares indicated higher', seen_at_label: '09:59:05', verification: 'syndication' }),
    card({ ref: 'E-14', type: 'Check', title: 'Three headlines, one event', seen_at_label: '10:04:10', verification: 'computed' }),
  ];
  const lines = ['Issuer newsroom · original release', 'Syndicated wire A', 'Syndicated wire B', 'News analyst · source resolution'];
  const rest = Array.from({ length: 11 }, (_, i) => card({ ref: 'X-' + i, section: 'tradable', type: 'Quote', title: 'Quote ' + i }));
  return {
    evidence: { run_id: RUN.run_id, run_source: runSource, as_of_bar: 10, independent_events: 1, cards: [...why, ...rest] },
    sourceLines: [...lines, ...rest.map(() => 'Desk · desk calculation')],
  };
}

export const VLTA: Schemas['Candidate'] = {
  instrument_id: 'vlta',
  sym: 'VLTA',
  name: 'Volta Instruments',
  strategy: 'Event continuation',
  strategy_version: 'event-continuation@5',
  v: 5,
  score: '-2.0',
  edge: '2.80',
  tail: '32.00',
  state: 'Skipped',
  why: 'Tail-loss penalty exceeds the lower bound on mean payoff.',
  candidate_rank: 3,
  valid_until: 'Next check 10:30 ET',
  pairs: [],
};

export const DISSENT_V1: Schemas['RoomDissent'] = {
  role: 5,
  severity: 'Medium',
  bar: 8,
  on_plan: 'v1',
  claim: 'a stop can fill well below its trigger. A gap to $48.90 would lose $46.60.',
  topic: 'gap risk',
  answer: 'The Planner kept the stop and sized to 40 shares so the gap case stays inside your limit.',
};
export const DISSENT_V2: Schemas['RoomDissent'] = {
  role: 5,
  severity: 'Low',
  bar: 20,
  on_plan: 'v2',
  claim: '$50.60 sits inside the last two candles’ range, so noise could trigger it early.',
  topic: 'noise',
  answer: 'The Planner kept it to lock in the gain.',
};

export const EXTRAS: Schemas['ProposalExtras'] = {
  rationale: 'A confirmed issuer release, an 8 bp spread and volume above the gate cleared every check.',
  chosen: { name: 'Event continuation v3', strategy_version: 'event-continuation@3', score_bp: '18.0' },
  runner_up: {
    name: 'Range breakout v2',
    symbol: 'ORLN',
    strategy_version: 'range-breakout@2',
    score_bp: '6.0',
    note: 'its breakout was confirmed, but the conservative payoff was smaller',
  },
};

export const RISK_NOW: Schemas['RiskNow'] = {
  held_qty: 40,
  avg_entry_price: '50.03',
  protective_stop: '49.50',
  gap_offset: '0.60',
  gap_price: '48.90',
  loss_at_stop: '-21.20',
  loss_at_gap: '-45.20',
  trailing_exit_close: null,
  final_target: '51.10',
};
