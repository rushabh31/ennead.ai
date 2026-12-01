// @vitest-environment node
/** The mock's plan grid equals the golden vector contracts/test-vectors/plan-negotiation.json (A §4.2, §5.1). */
import { describe, expect, it } from 'vitest';
import vector from '../../../../../contracts/test-vectors/plan-negotiation.json';
import { createMock } from '../../mocks';
import { crewTerms, grid, stopBounds, target2Bounds, boundsView } from '../../mocks/plan';

const limits = { loss: 2500, stress: 5500, dayLoss: 10000, dayUsed: 0 };
const ctx = { decision_id: 'd', proposal_digest: 'sha256:' + '0'.repeat(64), mandate_revision: 1 };
/** a point without its digest (the vector pins the digests from the Rust implementation) */
const strip = (p: object) => {
  const { terms_digest: _d, ...rest } = p as Record<string, unknown>;
  return rest;
};

describe('plan grid (pure, cents)', () => {
  it('bounds: stop 49.35..49.95, target 2 50.90..51.25, step 0.05', () => {
    const t = crewTerms(5110);
    expect(boundsView(stopBounds(t))).toEqual(vector.bounds.stop);
    expect(boundsView(target2Bounds(t)!)).toEqual(vector.bounds.target2);
  });

  it('every point of the 13 x 8 grid equals the vector, issues and texts included', () => {
    const points = grid(crewTerms(5110), limits, 5003, ctx);
    expect(points).toHaveLength(vector.grid_shape.points);
    expect(points.map(strip)).toEqual((vector.points as Record<string, unknown>[]).map(strip));
    expect(strip(points.find((p) => p.is_crew)! as never)).toEqual(strip(vector.crew as never));
  });

  it('without a final target (@3): one point per stop, the trailing leg as the rest', () => {
    const points = grid(crewTerms(null), limits, 5003, ctx);
    expect(points).toHaveLength(vector.no_final_target.points);
    const crew = points.find((p) => p.is_crew)!;
    for (const [k, v] of Object.entries(vector.no_final_target.crew)) expect(crew[k as keyof typeof crew], k).toEqual(v);
  });

  it('terms digests are digest-shaped, distinct per point and stable', () => {
    const a = grid(crewTerms(5110), limits, 5003, ctx);
    const b = grid(crewTerms(5110), limits, 5003, ctx);
    expect(a.every((p) => /^sha256:[0-9a-f]{64}$/.test(p.terms_digest))).toBe(true);
    expect(new Set(a.map((p) => p.terms_digest)).size).toBe(a.length);
    expect(a.map((p) => p.terms_digest)).toEqual(b.map((p) => p.terms_digest));
  });
});

describe('getPlanOptions (mock world)', () => {
  it('the default world (earnings-session-t2) serves the vector grid for the pending seed decision', async () => {
    const mock = createMock({ engine: 'ennead' });
    const run = mock.world!.find(mock.seedRunId);
    const res = await mock.fetch(`/v1/decisions/${run.decisionId}/plan-options`);
    const body = await res.json();
    expect(res.status).toBe(200);
    expect(body.editable).toBe(true);
    expect(body.not_editable_reason).toBeNull();
    expect(body.quantity).toBe(40);
    expect(body.bounds).toEqual(vector.bounds);
    expect(body.points.map(strip)).toEqual((vector.points as Record<string, unknown>[]).map(strip));
    expect(strip(body.crew)).toEqual(strip(vector.crew as never));
    expect(body.crew.terms_digest).toBe(body.points.find((p: { is_crew: boolean }) => p.is_crew).terms_digest);
    mock.dispose();
  });

  it("the earnings-session world (@3) has no target 2 bounds and 13 points", async () => {
    const mock = createMock({ engine: 'ennead', fixture: 'earnings-session' });
    const run = mock.world!.find(mock.seedRunId);
    const body = await (await mock.fetch(`/v1/decisions/${run.decisionId}/plan-options`)).json();
    expect(body.bounds.target2).toBeNull();
    expect(body.points).toHaveLength(13);
    expect(body.crew.rest_kind).toBe('trailing_exit');
    mock.dispose();
  });

  it('a decision that is no longer pending answers 200 with editable false and only the crew point', async () => {
    const mock = createMock({ engine: 'ennead' });
    mock.approveSeed();
    const run = mock.world!.find(mock.seedRunId);
    const body = await (await mock.fetch(`/v1/decisions/${run.decisionId}/plan-options`)).json();
    expect(body.editable).toBe(false);
    expect(typeof body.not_editable_reason).toBe('string');
    expect(body.points).toEqual([body.crew]);
    mock.dispose();
  });

  it('an unknown decision is 404', async () => {
    const mock = createMock({ engine: 'ennead' });
    expect((await mock.fetch('/v1/decisions/00000000-0000-4000-8000-0000000fffff/plan-options')).status).toBe(404);
    mock.dispose();
  });
});
