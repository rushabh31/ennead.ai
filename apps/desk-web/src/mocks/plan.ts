/**
 * Plan negotiation of the mock server (A §4.2, §5.1), in integer cents: the stop and Target 2 bounds, the grid of plan
 * points and their issues, and a deterministic terms digest. The grid must equal
 * contracts/test-vectors/plan-negotiation.json for the fixture proposal (a test compares every point but the digests,
 * which the vector pins from the Rust implementation).
 */
import { divRound, fmt, toCents, usd, type Cents } from './money';

/** The crew's terms of the fixture proposal (quantity 40, limit 50.05, stop 49.50, T1 50.75 x 25, trail 50.60). */
export interface PlanTerms {
  quantity: number;
  limit: Cents;
  crewStop: Cents;
  plannedLoss: Cents;
  stressExit: Cents;
  stressLoss: Cents;
  t1: Cents;
  scaleQty: number;
  trail: Cents;
  /** null: the proposal has no final target (`@3`) */
  crewT2: Cents | null;
}

export interface PlanLimits {
  loss: Cents;
  stress: Cents;
  dayLoss: Cents;
  /** realized plus marked loss already used today */
  dayUsed: Cents;
}

export const crewTerms = (crewT2: Cents | null): PlanTerms => ({
  quantity: 40, limit: 5005, crewStop: 4950, plannedLoss: 2480, stressExit: 4890, stressLoss: 4660, t1: 5075, scaleQty: 25, trail: 5060, crewT2,
});

/** the lowest low of the 10 bars ending at the proposal bar (fixture bars 1..10): 49.54 */
export const RECENT_RANGE_LOW: Cents = 4954;
/** the fixture's time stop (bar 23) as the advisory names it */
export const TIME_LIMIT_LABEL = '10:23 ET';
/** the fixed gate message of a refused loss limit (test-vectors/numeric.json#gates LOSS_LIMIT) */
export const LOSS_LIMIT_MESSAGE = 'Proposed exposure exceeds a loss limit.';

export type IssueCode =
  | 'PLANNED_LOSS_OVER_LIMIT'
  | 'DAILY_LOSS_OVER_LIMIT'
  | 'STRESS_OVER_LIMIT'
  | 'GATE'
  | 'STOP_INSIDE_RECENT_RANGE'
  | 'TARGET2_BELOW_MODEL'
  | 'TARGET2_BEYOND_MODEL';
export const LOSS_CODES: readonly IssueCode[] = ['PLANNED_LOSS_OVER_LIMIT', 'DAILY_LOSS_OVER_LIMIT', 'STRESS_OVER_LIMIT'];

export interface PlanIssue {
  code: IssueCode;
  role: number;
  blocking: boolean;
  gate: string | null;
  text: string;
}

/** One point of the grid, wire shape (`PlanPoint`): money as 2 dp strings. */
export interface PlanPoint {
  stop_trigger: string;
  target2: string | null;
  planned_loss: string;
  stress_exit_price: string;
  stress_loss: string;
  reward_target1: string;
  reward_target2: string | null;
  reward_rest: string | null;
  rest_kind: 'target2' | 'trailing_exit' | 'none';
  reward_total: string;
  risk_reward: string;
  risk_reward_label: string;
  issues: PlanIssue[];
  blocking: boolean;
  is_crew: boolean;
  terms_digest: string;
}

export interface Bounds {
  min: Cents;
  max: Cents;
  step: Cents;
}

/** `max(0.01, round_half_even(limit x 0.0010, 2))`: 0.05 for the 50.05 limit */
export const stepOf = (limit: Cents): Cents => Math.max(1, divRound(limit, 1000));

/** `min = crew - 3 steps` (floored so the stress exit stays above 0), `max = min(limit - 2 steps, trail - 1 step)` */
export function stopBounds(t: PlanTerms): Bounds {
  const step = stepOf(t.limit);
  const gap = t.crewStop - t.stressExit;
  let min = t.crewStop - 3 * step;
  while (min - gap <= 0) min += step;
  return { min, max: Math.min(t.limit - 2 * step, t.trail - step), step };
}

/** `min = max(crew_t2 - 4 steps, t1 + 1 step)`, `max = crew_t2 + 3 steps`; null without a final target */
export function target2Bounds(t: PlanTerms): Bounds | null {
  if (t.crewT2 === null) return null;
  const step = stepOf(t.limit);
  return { min: Math.max(t.crewT2 - 4 * step, t.t1 + step), max: t.crewT2 + 3 * step, step };
}

const range = (b: Bounds): Cents[] => {
  const out: Cents[] = [];
  for (let v = b.min; v <= b.max; v += b.step) out.push(v);
  return out;
};
export const onGrid = (b: Bounds, v: Cents) => v >= b.min && v <= b.max && (v - b.min) % b.step === 0;
export const boundsView = (b: Bounds) => ({ min: fmt(b.min), max: fmt(b.max), step: fmt(b.step) });

/** "1.4" from tenths */
const tenths = (n: number) => `${(n - (n % 10)) / 10}.${n % 10}`;

// ---- terms digest: a deterministic string hash (FNV-1a over the canonical JSON, eight lanes of 32 bits) ------------
function canonical(v: unknown): string {
  if (v === null || typeof v !== 'object') return JSON.stringify(v);
  if (Array.isArray(v)) return '[' + v.map(canonical).join(',') + ']';
  const o = v as Record<string, unknown>;
  return '{' + Object.keys(o).sort().map((k) => JSON.stringify(k) + ':' + canonical(o[k])).join(',') + '}';
}
export function hashDigest(v: unknown): string {
  const text = canonical(v);
  let out = '';
  for (let lane = 0; lane < 8; lane++) {
    let h = (0x811c9dc5 ^ Math.imul(lane + 1, 0x9e3779b1)) >>> 0;
    for (let i = 0; i < text.length; i++) h = Math.imul(h ^ text.charCodeAt(i), 0x01000193) >>> 0;
    out += h.toString(16).padStart(8, '0');
  }
  return 'sha256:' + out;
}

export interface DigestContext {
  decision_id: string;
  proposal_digest: string;
  mandate_revision: number;
}
/** A gate other than the loss limits that refuses the proposal (`GATE` issue on every point). */
export interface GateRefusal {
  code: string;
  message: string;
}

/**
 * One plan point (A §4.2): the losses move with the stop, the rewards with Target 2; issues in the vector's order
 * (planned loss, daily loss, stress, gate, recent range, T2 below, T2 beyond).
 */
export function pointAt(
  t: PlanTerms, limits: PlanLimits, entryRef: Cents, stop: Cents, t2: Cents | null, ctx: DigestContext, gate: GateRefusal | null = null,
): PlanPoint {
  const q = t.quantity;
  const rest = q - t.scaleQty;
  const shift = q * (t.crewStop - stop);
  const plannedLoss = t.plannedLoss + shift;
  const stressExit = stop - (t.crewStop - t.stressExit);
  const stressLoss = t.stressLoss + shift;
  const r1 = t.scaleQty * (t.t1 - entryRef);
  const r2 = t2 === null ? null : rest * (t2 - entryRef);
  const restReward = r2 ?? (rest > 0 ? rest * (t.trail - entryRef) : null);
  const total = r1 + (restReward ?? 0);
  const rr = divRound(total * 10, plannedLoss);
  const issues: PlanIssue[] = [];
  if (plannedLoss > limits.loss)
    issues.push({
      code: 'PLANNED_LOSS_OVER_LIMIT', role: 6, blocking: true, gate: 'LOSS_LIMIT',
      text: `A stop at ${usd(stop)} means a planned loss of ${usd(plannedLoss)}, over your ${usd(limits.loss)} per-trade limit. This cannot be sent.`,
    });
  if (plannedLoss > limits.dayLoss - limits.dayUsed)
    issues.push({
      code: 'DAILY_LOSS_OVER_LIMIT', role: 6, blocking: true, gate: 'LOSS_LIMIT',
      text: `A stop at ${usd(stop)} means a planned loss of ${usd(plannedLoss)}, over the ${usd(limits.dayLoss - limits.dayUsed)} left of your daily loss limit. This cannot be sent.`,
    });
  if (stressLoss > limits.stress)
    issues.push({
      code: 'STRESS_OVER_LIMIT', role: 5, blocking: true, gate: 'LOSS_LIMIT',
      text: `A gap to ${usd(stressExit)} would lose ${usd(stressLoss)}, over your ${usd(limits.stress)} stress limit.`,
    });
  if (gate) issues.push({ code: 'GATE', role: 6, blocking: true, gate: gate.code, text: gate.message });
  if (stop > RECENT_RANGE_LOW)
    issues.push({
      code: 'STOP_INSIDE_RECENT_RANGE', role: 2, blocking: false, gate: null,
      text: `A stop at ${usd(stop)} sits inside the range of the last ten candles. Ordinary noise could trigger it before the thesis plays out.`,
    });
  if (t2 !== null && t.crewT2 !== null && t2 < t.crewT2)
    issues.push({
      code: 'TARGET2_BELOW_MODEL', role: 3, blocking: false, gate: null,
      text: `A final target of ${usd(t2)} gives up ${usd(rest * (t.crewT2 - t2))} of modelled reward.`,
    });
  if (t2 !== null && t.crewT2 !== null && t2 > t.crewT2)
    issues.push({
      code: 'TARGET2_BEYOND_MODEL', role: 3, blocking: false, gate: null,
      text: `A final target of ${usd(t2)} is beyond the move the model supports. It may not fill before the ${TIME_LIMIT_LABEL} time limit.`,
    });
  const terms = {
    ...ctx, stop_trigger: fmt(stop), target2: t2 === null ? null : fmt(t2), planned_loss: fmt(plannedLoss), stress_exit_price: fmt(stressExit),
    stress_loss: fmt(stressLoss), issue_codes: issues.map((i) => i.code),
  };
  return {
    stop_trigger: fmt(stop),
    target2: t2 === null ? null : fmt(t2),
    planned_loss: fmt(plannedLoss),
    stress_exit_price: fmt(stressExit),
    stress_loss: fmt(stressLoss),
    reward_target1: fmt(r1),
    reward_target2: r2 === null ? null : fmt(r2),
    reward_rest: restReward === null ? null : fmt(restReward),
    rest_kind: t2 !== null ? 'target2' : restReward !== null ? 'trailing_exit' : 'none',
    reward_total: fmt(total),
    risk_reward: tenths(rr),
    risk_reward_label: rr < 10 ? 'under 1 to 1' : `${tenths(rr)} to 1`,
    issues,
    blocking: issues.some((i) => i.blocking),
    is_crew: stop === t.crewStop && t2 === t.crewT2,
    terms_digest: hashDigest(terms),
  };
}

/** The full grid: stop ascending, then Target 2 ascending; one point per stop without a final target. */
export function grid(t: PlanTerms, limits: PlanLimits, entryRef: Cents, ctx: DigestContext, gate: GateRefusal | null = null): PlanPoint[] {
  const stops = range(stopBounds(t));
  const b2 = target2Bounds(t);
  const targets: (Cents | null)[] = b2 ? range(b2) : [null];
  return stops.flatMap((s) => targets.map((t2) => pointAt(t, limits, entryRef, s, t2, ctx, gate)));
}

/** A 2 dp decimal string as cents, or null when it is not one. */
export function centsOrNull(v: unknown): Cents | null {
  if (typeof v !== 'string' || !/^\d+\.\d{2}$/.test(v)) return null;
  return toCents(v);
}
