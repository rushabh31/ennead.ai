// @vitest-environment node
/**
 * The Ennead_8 mock world (A §7): the default `earnings-session-t2` fixture (strategy @5, Target 2 at 51.10), the real
 * target2 level, approval with a plan override in the server's check order, Decision.effective / amendment, the new
 * transcript copy and a world in which Target 2 fills.
 */
import { describe, expect, it } from 'vitest';
import room from '../../../../../contracts/test-vectors/room.json';
import plan from '../../../../../contracts/test-vectors/plan-negotiation.json';
import { createMock, type Mock } from '../../mocks';

const PAPER = '00000000-0000-4000-8000-000000000002';
type Json = Record<string, any>;

async function get(mock: Mock, url: string): Promise<Json> {
  const res = await mock.fetch(url);
  return { status: res.status, ...(await res.json()) };
}
async function post(mock: Mock, url: string, body: unknown = {}): Promise<Json> {
  const res = await mock.fetch(url, { method: 'POST', headers: { 'content-type': 'application/json', 'idempotency-key': 'k' + Math.random() }, body: JSON.stringify(body) });
  const text = await res.text();
  return { status: res.status, ...(text ? JSON.parse(text) : {}) };
}
const seed = (mock: Mock) => mock.world!.find(mock.seedRunId);
const snap = (mock: Mock, runId = mock.seedRunId) => get(mock, `/v1/runs/${runId}/snapshot?environment=paper`);
const options = (mock: Mock) => get(mock, `/v1/decisions/${seed(mock).decisionId}/plan-options`);
const pointOf = (o: Json, stop: string, t2: string | null) => o.points.find((p: Json) => p.stop_trigger === stop && p.target2 === t2);
const approve = (mock: Mock, override?: unknown) =>
  post(mock, `/v1/decisions/${seed(mock).decisionId}/approve`, override === undefined ? {} : { plan_override: override });

describe('default world: earnings-session-t2', () => {
  it('seeds runs of the t2 fixture on @5 mandates that can run it', async () => {
    const mock = createMock({ engine: 'ennead' });
    const run = await get(mock, `/v1/runs/${mock.seedRunId}`);
    expect(run.fixture).toBe('earnings-session-t2');
    const mandates = await get(mock, `/v1/accounts/${PAPER}/mandates`);
    expect(mandates.items[0].strategy_version_ids).toEqual(['event-continuation@5']);
    expect(mandates.items[0].runnable_fixtures).toEqual(['earnings-session', 'wide-spread-session', 'earnings-session-t2']);
    const d = await get(mock, `/v1/decisions/${seed(mock).decisionId}`);
    expect(d.proposal.strategy_version).toBe('event-continuation@5');
    expect(d.proposal.exit_policy.final_target).toEqual({ trigger_close_gte: '51.10' });
    expect(d.amendment).toBeNull();
    expect(d.effective).toEqual({ stop_trigger: '49.50', target2: '51.10', planned_loss: '24.80', stress_exit_price: '48.90', stress_loss: '46.60' });
    mock.dispose();
  });

  it('the plan carries the real target2 level of room.json (hit_bar on target2 only)', async () => {
    const mock = createMock({ engine: 'ennead' });
    const s = await snap(mock);
    const t2 = s.plan.levels.find((l: Json) => l.kind === 'target2');
    expect(t2).toEqual(room.target2_cases.snapshots[0]!.plan_levels[0]);
    expect(s.plan.levels.filter((l: Json) => 'hit_bar' in l).map((l: Json) => l.kind)).toEqual(['target2']);
    expect(s.plan.levels.find((l: Json) => l.kind === 'stop')).toMatchObject({ price: '49.50', pnl: '-24.80' });
    mock.dispose();
  });

  it('the copy names Event continuation v5; the earnings-session world keeps v3 and has no Target 2', async () => {
    const mock = createMock({ engine: 'ennead' });
    const s = await snap(mock);
    expect(s.transcript.find((x: Json) => x.title === 'Strategy selected').detail).toContain('Event continuation v5');
    expect(s.proposal_extras.chosen).toEqual({ name: 'Event continuation v5', strategy_version: 'event-continuation@5', score_bp: '18.00' });
    mock.dispose();

    const old = createMock({ engine: 'ennead', fixture: 'earnings-session' });
    const o = await snap(old);
    expect((await get(old, `/v1/runs/${old.seedRunId}`)).fixture).toBe('earnings-session');
    expect(o.transcript.find((x: Json) => x.title === 'Strategy selected').detail).toContain('Event continuation v3');
    expect(o.transcript.find((x: Json) => x.title === 'Plan v1 proposed').detail).not.toContain('51.10');
    expect(o.plan.levels.map((l: Json) => l.kind)).not.toContain('target2');
    const d = await get(old, `/v1/decisions/${seed(old).decisionId}`);
    expect(d.proposal.strategy_version).toBe('event-continuation@3');
    expect(d.proposal.exit_policy).not.toHaveProperty('final_target');
    expect(d.effective.target2).toBeNull();
    old.dispose();
  });

  it('proposal_extras gains chosen and runner_up with the ORLN note', async () => {
    const mock = createMock({ engine: 'ennead' });
    const s = await snap(mock);
    expect(s.proposal_extras.runner_up).toEqual({
      name: 'Range breakout v2', symbol: 'ORLN', strategy_version: 'range-breakout@2', score_bp: '6.00',
      note: 'its breakout was confirmed, but the conservative payoff was smaller',
    });
    mock.dispose();
  });
});

describe('approve with plan_override (A §4.3)', () => {
  it('stores the amendment only on the accept path and the readers follow the effective terms', async () => {
    const mock = createMock({ engine: 'ennead' });
    const o = await options(mock);
    const point = pointOf(o, '49.60', '51.00');
    const res = await approve(mock, { stop_trigger: '49.60', target2: '51.00', terms_digest: point.terms_digest });
    expect(res.status).toBe(200);
    const d = await get(mock, `/v1/decisions/${seed(mock).decisionId}`);
    expect(d.amendment).toMatchObject({ stop_trigger: '49.60', target2: '51.00', planned_loss: '20.80', stress_exit_price: '49.00', stress_loss: '42.60', terms_digest: point.terms_digest });
    expect(d.effective).toEqual({ stop_trigger: '49.60', target2: '51.00', planned_loss: '20.80', stress_exit_price: '49.00', stress_loss: '42.60' });
    expect(d.review).toMatchObject({ stop_trigger: '49.60', modeled_gap_loss: '42.60' });
    const s = await snap(mock);
    const answered = s.transcript.filter((x: Json) => x.role === -2);
    const copy = room.target2_cases.transcript_copy;
    expect(answered.map((x: Json) => [x.title, x.detail])).toEqual([
      [copy.plan_changed.title, copy.plan_changed.detail],
      [copy.approved.title, copy.approved.detail.replace('{env}', 'paper')],
    ]);
    // one event, two rows: the approval carries the amendment
    expect(answered[0].seq).toBe(answered[1].seq);
    const granted = s.events.find((e: Json) => e.type === 'approval.granted');
    expect(granted.payload.amendment).toMatchObject({ crew_stop: '49.50', stop_trigger: '49.60', crew_target2: '51.10', target2: '51.00', planned_loss: '20.80' });
    expect(s.plan.levels.find((l: Json) => l.kind === 'stop')).toMatchObject({ price: '49.60', pnl: '-20.80' });
    expect(s.plan.levels.find((l: Json) => l.kind === 'target2')).toMatchObject({ price: '51.00', qty: 15 });
    mock.dispose();
  });

  it('the crew point is no override: nothing is stored and no plan-change row appears', async () => {
    const mock = createMock({ engine: 'ennead' });
    const o = await options(mock);
    expect((await approve(mock, { stop_trigger: '49.50', target2: '51.10', terms_digest: o.crew.terms_digest })).status).toBe(200);
    expect((await get(mock, `/v1/decisions/${seed(mock).decisionId}`)).amendment).toBeNull();
    expect((await snap(mock)).transcript.filter((x: Json) => x.role === -2).map((x: Json) => x.title)).toEqual(['You approved']);
    mock.dispose();
  });

  it.each(plan.off_grid)('off the grid is 422 VALIDATION on the named field ($plan_override.stop_trigger / $plan_override.target2)', async (c) => {
    const mock = createMock({ engine: 'ennead' });
    const res = await approve(mock, { ...c.plan_override, terms_digest: 'sha256:' + '0'.repeat(64) });
    expect(res.status).toBe(422);
    expect(res.code).toBe(c.expect.code);
    expect(res.violations[0].field).toBe(c.expect.field);
    expect(seed(mock).amendment).toBeUndefined();
    expect(mock.world!.isPending(seed(mock))).toBe(true);
    mock.dispose();
  });

  it('a stale terms digest is 412 PRECONDITION_FAILED with the fresh point as current', async () => {
    const mock = createMock({ engine: 'ennead' });
    const o = await options(mock);
    const res = await approve(mock, { stop_trigger: '49.60', target2: '51.00', terms_digest: o.crew.terms_digest });
    expect(res.status).toBe(412);
    expect(res.code).toBe('PRECONDITION_FAILED');
    expect(res.current).toEqual(pointOf(o, '49.60', '51.00'));
    expect(seed(mock).amendment).toBeUndefined();
    mock.dispose();
  });

  it('a blocking loss issue is 422 POLICY_REJECTED with the LOSS_LIMIT gate and the issue texts', async () => {
    const mock = createMock({ engine: 'ennead' });
    const p = pointOf(await options(mock), '49.35', '51.10');
    const res = await approve(mock, { stop_trigger: '49.35', target2: '51.10', terms_digest: p.terms_digest });
    expect(res.status).toBe(422);
    expect(res).toMatchObject({ code: 'POLICY_REJECTED', gate: 'LOSS_LIMIT', message: 'Proposed exposure exceeds a loss limit.' });
    expect(res.violations.map((v: Json) => v.message)).toEqual([p.issues[0].text]);
    expect(seed(mock).amendment).toBeUndefined();
    mock.dispose();
  });

  it('each step wins over the later ones', async () => {
    // status (5) before the grid (9): a declined decision answers 409 CONFLICT to an off-grid override
    let mock = createMock({ engine: 'ennead' });
    await post(mock, `/v1/decisions/${seed(mock).decisionId}/decline`);
    expect((await approve(mock, { stop_trigger: '49.52', target2: '51.10', terms_digest: 'x' })).code).toBe('CONFLICT');
    mock.dispose();
    // the grid (9) before the digest (11)
    mock = createMock({ engine: 'ennead' });
    expect((await approve(mock, { stop_trigger: '49.52', target2: '51.10', terms_digest: 'x' })).code).toBe('VALIDATION');
    mock.dispose();
    // the mandate revision (10) before the digest (11)
    mock = createMock({ engine: 'ennead' });
    mock.world!.mandate(seed(mock).mandateId).revision += 1;
    expect((await approve(mock, { stop_trigger: '49.60', target2: '51.00', terms_digest: 'x' })).code).toBe('REQUOTE_REQUIRED');
    mock.dispose();
    // a blocking loss issue (12) before the gates (13): a paused account still answers LOSS_LIMIT
    // (the grid is read after the pause: a new GATE issue changes every point's terms digest)
    mock = createMock({ engine: 'ennead' });
    mock.world!.accounts.paper.paused = true;
    const p = pointOf(await options(mock), '49.35', '51.10');
    const res = await approve(mock, { stop_trigger: '49.35', target2: '51.10', terms_digest: p.terms_digest });
    expect([res.code, res.gate]).toEqual(['POLICY_REJECTED', 'LOSS_LIMIT']);
    mock.dispose();
    // the gates (13) refuse an otherwise valid override with their own code, and nothing is stored
    mock = createMock({ engine: 'ennead' });
    mock.world!.accounts.paper.paused = true;
    const q = pointOf(await options(mock), '49.60', '51.00');
    expect(q.issues.map((i: Json) => i.code)).toContain('GATE');
    const gated = await approve(mock, { stop_trigger: '49.60', target2: '51.00', terms_digest: q.terms_digest });
    expect([gated.code, gated.gate]).toEqual(['POLICY_REJECTED', 'ACCOUNT_PAUSED']);
    expect(seed(mock).amendment).toBeUndefined();
    mock.dispose();
  });

  it('a target 2 on a plan without one is 422 on plan_override.target2', async () => {
    const mock = createMock({ engine: 'ennead', fixture: 'earnings-session' });
    const res = await approve(mock, { stop_trigger: '49.60', target2: '51.00', terms_digest: 'x' });
    expect([res.status, res.violations[0].field]).toEqual([422, 'plan_override.target2']);
    mock.dispose();
  });
});

describe('transcript copy (room.json transcript_copy)', () => {
  const copy = room.target2_cases.transcript_copy;
  const you = async (mock: Mock) => (await snap(mock)).transcript.filter((x: Json) => x.role === -2).map((x: Json) => [x.title, x.detail]);

  it('declined, flattened and cancelled', async () => {
    let mock = createMock({ engine: 'ennead' });
    await post(mock, `/v1/decisions/${seed(mock).decisionId}/decline`);
    expect(await you(mock)).toEqual([[copy.declined.title, copy.declined.detail]]);
    mock.dispose();

    mock = createMock({ engine: 'ennead' });
    mock.approveSeed();
    mock.advance(15);
    mock.world!.flatten(seed(mock));
    // the v8 reference copy (room.json's "Sell {qty} shares at market." differs: reported as a CONTRACT ISSUE)
    expect((await you(mock)).at(-1)).toEqual([copy.flattened.title, 'Sell everything at market.']);
    mock.dispose();

    mock = createMock({ engine: 'ennead' });
    mock.approveSeed();
    mock.advance(12);
    mock.world!.flatten(seed(mock));
    expect((await you(mock)).at(-1)).toEqual(['You flattened', 'Cancel the 24 working shares and sell everything at market.']);
    mock.dispose();

    mock = createMock({ engine: 'ennead' });
    mock.approveSeed();
    mock.world!.cancelWorking(seed(mock));
    expect((await you(mock)).at(-1)).toEqual([copy.cancelled.title, copy.cancelled.detail]);
    mock.dispose();
  });
});

describe('targetFills: a world in which Target 2 fills (A §7)', () => {
  it('T2 triggers on the bar-21 close, the last 15 fill at 51.18, and the receipt is gross 36.50, net 35.10', async () => {
    const mock = createMock({ engine: 'ennead', targetFills: true });
    mock.approveSeed();
    mock.advance(23);
    const r = seed(mock);
    expect(r.status).toBe('Closed');
    expect(r.bar).toBe(22);
    const s = await snap(mock);
    expect(s.bars.slice(21).map((b: Json) => b.close)).toEqual(['51.14', '51.18', '51.05']);
    const reached = s.transcript.find((x: Json) => x.title === 'Target 2 reached');
    expect(reached).toMatchObject({ bar: 21, role: 7, kind: 'Order', detail: 'The close of $51.14 reached $51.10. Selling the last 15 shares at market.' });
    expect(s.events.find((e: Json) => e.seq === reached.seq)).toMatchObject({ type: 'exit.triggered', payload: { rule: 'final_target' } });
    expect(s.transcript.find((x: Json) => x.title === 'Target 2 filled')).toMatchObject({ bar: 22, role: -1, kind: 'Sell', qty: -15, price: '51.18' });
    expect(s.transcript.find((x: Json) => x.title === 'Receipt reconciled').detail).toBe(
      'Gross gain $36.50. Fees $0.40, model costs $0.84 and other costs $0.16 leave $35.10.',
    );
    expect(s.plan.levels.find((l: Json) => l.kind === 'target2')).toMatchObject({ price: '51.10', hit_bar: 21 });
    expect(s.handoffs.find((h: Json) => h.from === 7 && h.to === -1 && h.bar === 21).label).toBe('Sell the rest at target 2');
    const receipt = await get(mock, `/v1/runs/${mock.seedRunId}/receipt`);
    expect(receipt).toMatchObject({ exit_proceeds: '2037.70', entry_basis: '2001.20', gross_realized: '36.50', broker_fees: '0.40', net_contribution: '35.10' });
    mock.dispose();
  });

  it('before the trigger the target2 level is not hit', async () => {
    const mock = createMock({ engine: 'ennead', targetFills: true });
    mock.approveSeed();
    mock.advance(20);
    expect((await snap(mock)).plan.levels.find((l: Json) => l.kind === 'target2').hit_bar).toBeNull();
    mock.dispose();
  });
});

describe('crew projections (A §4.5, §5.5)', () => {
  it('thoughts and handoffs follow the clock, with the person (−2) and the gateway (−1)', async () => {
    const mock = createMock({ engine: 'ennead' });
    let s = await snap(mock);
    expect(s.thoughts.every((t: Json) => t.bar <= 10 && t.origin === 'fixture' && t.untrusted === false)).toBe(true);
    expect(s.thoughts).toHaveLength(15);
    expect(s.thoughts.find((t: Json) => t.role === 4 && t.bar === 8).text).toContain('Event continuation v5 scores 18 bp');
    expect(s.handoffs.find((h: Json) => h.from === 6 && h.to === -2)).toMatchObject({ bar: 10, label: 'Asks for your call', tension: false });
    expect(s.handoffs.filter((h: Json) => h.tension).map((h: Json) => [h.from, h.to])).toEqual([[5, 6]]);
    expect(s.handoffs.every((h: Json) => typeof h.event_id === 'string' && h.event_id.length > 0)).toBe(true);
    mock.approveSeed();
    mock.advance(23);
    s = await snap(mock);
    expect(s.handoffs.map((h: Json) => [h.from, h.to, h.label])).toEqual(expect.arrayContaining([[-2, -1, 'You approved'], [-1, 8, 'Reconcile']]));
    mock.dispose();
  });

  it('risk_now: null when flat; effective terms and gap_offset 0.60 while held', async () => {
    const mock = createMock({ engine: 'ennead' });
    expect((await snap(mock)).risk_now).toBeNull();
    mock.approveSeed();
    mock.advance(15);
    expect((await snap(mock)).risk_now).toEqual({
      held_qty: 40, avg_entry_price: '50.03', protective_stop: '49.50', gap_offset: '0.60', gap_price: '48.90', loss_at_stop: '-21.20',
      loss_at_gap: '-45.20', trailing_exit_close: '50.60', final_target: '51.10',
    });
    mock.dispose();
  });

  it('rationale_seqs: the research events of roles 1–4 up to the proposal, in order', async () => {
    const mock = createMock({ engine: 'ennead' });
    const s = await snap(mock);
    const roleOf = (seq: number) => s.events.find((e: Json) => e.seq === seq).display.role;
    expect(s.rationale_seqs.map(roleOf)).toEqual([1, 2, 3, 4]);
    expect([...s.rationale_seqs].sort((a: number, b: number) => a - b)).toEqual(s.rationale_seqs);
    mock.dispose();
  });
});
