/** The 104-point fixture grid (contracts/test-vectors/plan-negotiation.json) as a `PlanOptions`, with stand-in digests. */
import plan from '../../../../../contracts/test-vectors/plan-negotiation.json';
import type { PlanOptions, PlanPoint } from '../../room/negotiation';

export const DECISION = '00000000-0000-4000-8000-0000000000d1';
export const DIGEST = 'a'.repeat(64);
export const digestOf = (i: number) => String(i).padStart(64, '0');

export function fixtureGrid(over: Partial<PlanOptions> = {}): PlanOptions {
  const points = (plan.points as unknown as PlanPoint[]).map((p, i) => ({ ...p, terms_digest: digestOf(i) }));
  const crew = points.find((p) => p.is_crew)!;
  return {
    decision_id: DECISION,
    proposal_digest: DIGEST,
    mandate_revision: 1,
    environment: 'paper',
    editable: true,
    not_editable_reason: null,
    quantity: plan.inputs.proposal.quantity,
    crew,
    bounds: plan.bounds as PlanOptions['bounds'],
    points,
    computed_at: '2026-11-20T15:10:00Z',
    ...over,
  };
}

/** The same proposal without a final target: one point per stop (`bounds.target2` null). */
export function noTargetGrid(): PlanOptions {
  const g = fixtureGrid();
  const points = g.points
    .filter((p) => p.target2 === '51.10')
    .map((p) => ({ ...p, target2: null, reward_target2: null, rest_kind: 'none' as const }));
  return { ...g, bounds: { stop: g.bounds.stop, target2: null }, points, crew: points.find((p) => p.is_crew)! };
}
