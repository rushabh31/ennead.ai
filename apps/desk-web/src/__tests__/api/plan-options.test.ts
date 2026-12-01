/**
 * The data layer of Ennead_8 (A §7): `apiX.planOptions` cached per decision and invalidated on run events, on an answer
 * and after a 409; `planOverrideOf` sends an override only for a point that differs from the crew's; the approval key;
 * `apiX.runEvidence` and `apiX.getAttention`.
 */
import { afterEach, describe, expect, it } from 'vitest';
import { ApiError, apiX, approveKeyOf, invalidatePlanOptions, planOverrideOf, resetClient } from '../../api/client';
import type { PlanOptions } from '../../api/types';
import { createMock, installMock, type Mock } from '../../mocks';

let uninstall: (() => void) | undefined;
afterEach(() => {
  uninstall?.();
  uninstall = undefined;
});
function setup(options: Parameters<typeof createMock>[0] = {}): Mock {
  resetClient();
  const mock = createMock({ engine: 'ennead', ...options });
  uninstall = installMock(mock);
  return mock;
}
const gets = (mock: Mock) => mock.calls.filter((c) => c.operation === 'getPlanOptions').length;
const seed = (mock: Mock) => mock.world!.find(mock.seedRunId);
const point = (o: PlanOptions, stop: string, t2: string | null) => o.points.find((p) => p.stop_trigger === stop && p.target2 === t2)!;

describe('apiX.planOptions cache', () => {
  it('serves one GET per decision until invalidated (by decision, by run, or all)', async () => {
    const mock = setup();
    const id = seed(mock).decisionId;
    const a = await apiX.planOptions(id, { runId: mock.seedRunId });
    const b = await apiX.planOptions(id);
    expect(b).toBe(a);
    expect(gets(mock)).toBe(1);
    invalidatePlanOptions({ runId: mock.seedRunId });
    await apiX.planOptions(id);
    expect(gets(mock)).toBe(2);
    invalidatePlanOptions({ decisionId: id });
    await apiX.planOptions(id);
    invalidatePlanOptions();
    await apiX.planOptions(id);
    expect(gets(mock)).toBe(4);
    invalidatePlanOptions({ runId: 'another-run' });
    await apiX.planOptions(id);
    expect(gets(mock)).toBe(4);
  });

  it('concurrent reads share one request; a grid of another digest or mandate revision is refetched; fresh skips the cache', async () => {
    const mock = setup();
    const id = seed(mock).decisionId;
    const [a, b] = await Promise.all([apiX.planOptions(id), apiX.planOptions(id)]);
    expect(a).toBe(b);
    expect(gets(mock)).toBe(1);
    await apiX.planOptions(id, { expect: { proposal_digest: a.proposal_digest, mandate_revision: a.mandate_revision } });
    expect(gets(mock)).toBe(1);
    await apiX.planOptions(id, { expect: { mandate_revision: a.mandate_revision + 1 } });
    expect(gets(mock)).toBe(2);
    await apiX.planOptions(id, { fresh: true });
    expect(gets(mock)).toBe(3);
  });

  it('a response requested before an invalidation is not cached', async () => {
    const mock = setup();
    const id = seed(mock).decisionId;
    const pending = apiX.planOptions(id);
    invalidatePlanOptions();
    await pending;
    await apiX.planOptions(id);
    expect(gets(mock)).toBe(2);
  });

  it('a 412 stale digest from approve invalidates the grid, and so does a successful approval', async () => {
    const mock = setup();
    const r = seed(mock);
    const d = await apiX.planOptions(r.decisionId);
    const body = { proposal_digest: d.proposal_digest, account_id: '00000000-0000-4000-8000-000000000002', environment: 'paper' as const, expires_at: '2026-11-20T15:15:00Z', live_acknowledged: false };
    // a stale digest: 412 PRECONDITION_FAILED (rulings §21) with the fresh point
    const stale = { stop_trigger: '49.60', target2: '51.00', terms_digest: d.crew.terms_digest };
    const error = await apiX.approveDecision(r.decisionId, { ...body, plan_override: stale }).catch((e: unknown) => e as ApiError);
    expect(error).toBeInstanceOf(ApiError);
    expect((error as ApiError).status).toBe(412);
    expect((error as ApiError).current).toEqual(point(d, '49.60', '51.00'));
    await apiX.planOptions(r.decisionId);
    expect(gets(mock)).toBe(2);
    // approve the crew point: the grid is no longer editable
    await apiX.approveDecision(r.decisionId, body);
    const after = await apiX.planOptions(r.decisionId);
    expect(gets(mock)).toBe(3);
    expect(after.editable).toBe(false);
  });

  it('resetClient empties the cache', async () => {
    const mock = setup();
    await apiX.planOptions(seed(mock).decisionId);
    resetClient();
    await apiX.planOptions(seed(mock).decisionId);
    expect(gets(mock)).toBe(2);
  });
});

describe('planOverrideOf and the approval key', () => {
  it('the crew point is no override; another point sends its stop, target 2 and digest', async () => {
    const mock = setup();
    const o = await apiX.planOptions(seed(mock).decisionId);
    expect(planOverrideOf(o, o.crew)).toBeUndefined();
    expect(planOverrideOf(o, point(o, '49.50', '51.10'))).toBeUndefined();
    expect(planOverrideOf(o, null)).toBeUndefined();
    const moved = point(o, '49.60', '51.10');
    expect(planOverrideOf(o, moved)).toEqual({ stop_trigger: '49.60', target2: '51.10', terms_digest: moved.terms_digest });
    expect(approveKeyOf(planOverrideOf(o, moved))).toBe('approve:' + moved.terms_digest);
    expect(approveKeyOf(undefined)).toBe('approve:crew');
  });

  it('a plan without a second target sends target2 null', async () => {
    const mock = setup({ fixture: 'earnings-session' });
    const o = await apiX.planOptions(seed(mock).decisionId);
    expect(o.bounds.target2).toBeNull();
    const moved = point(o, '49.60', null);
    expect(planOverrideOf(o, moved)).toEqual({ stop_trigger: '49.60', target2: null, terms_digest: moved.terms_digest });
  });

  it('the override sent through apiX.approveDecision is stored as the amendment', async () => {
    const mock = setup();
    const r = seed(mock);
    const o = await apiX.planOptions(r.decisionId);
    const override = planOverrideOf(o, point(o, '49.60', '51.00'))!;
    await apiX.approveDecision(
      r.decisionId,
      { proposal_digest: o.proposal_digest, account_id: '00000000-0000-4000-8000-000000000002', environment: 'paper', expires_at: '2026-11-20T15:15:00Z', live_acknowledged: false, plan_override: override },
      { idempotencyKey: approveKeyOf(override) },
    );
    const call = mock.calls.find((c) => c.operation === 'approveDecision')!;
    expect(call.headers['idempotency-key']).toBe('approve:' + override.terms_digest);
    expect((call.body as { plan_override: unknown }).plan_override).toEqual(override);
    expect(r.amendment).toMatchObject({ digest: override.terms_digest });
  });

  it('a same-terms replay replays; crew terms after an override approval is a 409', async () => {
    const mock = setup();
    const r = seed(mock);
    const o = await apiX.planOptions(r.decisionId);
    const override = planOverrideOf(o, point(o, '49.60', '51.00'))!;
    const body = { proposal_digest: o.proposal_digest, account_id: '00000000-0000-4000-8000-000000000002', environment: 'paper' as const, expires_at: '2026-11-20T15:15:00Z', live_acknowledged: false };
    await apiX.approveDecision(r.decisionId, { ...body, plan_override: override }, { idempotencyKey: approveKeyOf(override) });
    const again = await apiX.approveDecision(r.decisionId, { ...body, plan_override: override }, { idempotencyKey: approveKeyOf(override) });
    expect((again as { replayed: boolean }).replayed).toBe(true);
    const other = planOverrideOf(o, point(o, '49.70', '51.00'))!;
    const diff = await apiX.approveDecision(r.decisionId, { ...body, plan_override: other }, { idempotencyKey: approveKeyOf(other) }).catch((e: unknown) => e as ApiError);
    expect((diff as ApiError).status).toBe(409);
    expect((diff as ApiError).message).toBe('The decision was already approved with other plan terms.');
    const error = await apiX.approveDecision(r.decisionId, body, { idempotencyKey: approveKeyOf(undefined) }).catch((e: unknown) => e as ApiError);
    expect((error as ApiError).status).toBe(409);
    expect((error as ApiError).message).toBe('The decision was already approved with other plan terms.');
  });
});

describe('apiX.runEvidence and apiX.getAttention', () => {
  it('read the contract paths', async () => {
    const mock = setup();
    const ev = await apiX.runEvidence(mock.seedRunId, 2, 'paper');
    expect(ev.cards.map((c) => c.number)).toEqual([10]);
    expect(mock.calls.at(-1)!.url).toBe(`/v1/runs/${mock.seedRunId}/evidence?bar=2&environment=paper`);
    const att = await apiX.getAttention('00000000-0000-4000-8000-000000000002');
    expect(att.items.map((i) => i.kind)).toEqual(['decision']);
  });
});
