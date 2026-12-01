/** Test helpers for the plan store: a stubbed grid read and a registered decision. */
import { vi } from 'vitest';
import { apiX } from '../../api/client';
import { registerDecision, type DecisionKey, type PlanOptions } from '../../room/negotiation';
import { DECISION, DIGEST, fixtureGrid } from './grid';

export const RUN = '00000000-0000-4000-8000-0000000000r1';

/** Every plan-options read answers `grid()`; returns the spy (its call count is the number of GETs). */
export function stubGrid(grid: () => PlanOptions | Promise<PlanOptions> = () => fixtureGrid()) {
  const fn = vi.fn(async () => grid());
  const spy = vi.spyOn(apiX, 'planOptions').mockImplementation(fn as never);
  return Object.assign(fn, { restore: () => spy.mockRestore() });
}

export const key = (over: Partial<DecisionKey> = {}): DecisionKey => ({
  runId: RUN,
  decisionId: DECISION,
  proposalDigest: DIGEST,
  mandateRevision: 1,
  pending: true,
  seq: 1,
  ...over,
});

/** let the coalescing timer and the read settle */
export const flush = async () => {
  for (let i = 0; i < 4; i++) await new Promise((done) => setTimeout(done, 0));
};

export async function registered(over: Partial<DecisionKey> = {}) {
  registerDecision(key(over));
  await flush();
}
