// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import * as announce from '../../shell/announce';
import {
  applyPlanEdit,
  DRAFT_CLEARED,
  negotiationOf,
  registerDecision,
  resetNegotiation,
} from '../../room/negotiation';
import { DECISION, DIGEST, fixtureGrid, noTargetGrid } from './grid';
import { flush, key, registered, RUN, stubGrid } from './store';

let grid: ReturnType<typeof stubGrid>;
let said: string[];
beforeEach(() => {
  resetNegotiation();
  sessionStorage.clear();
  grid = stubGrid();
  said = [];
  vi.spyOn(announce, 'announce').mockImplementation((m) => void said.push(m));
});
afterEach(() => {
  grid.restore();
  vi.restoreAllMocks();
});

const storageKey = `desk.planDraft:${DECISION}:${DIGEST}`;

describe('the plan store', () => {
  test('selecting points and nudging costs no request', async () => {
    await registered();
    expect(grid).toHaveBeenCalledTimes(1);
    let n = negotiationOf(RUN);
    expect(n.point?.is_crew).toBe(true);
    expect(n.stops).toHaveLength(13);
    expect(n.targets).toHaveLength(8);
    n.setDraft('stop', '49.6');
    n = negotiationOf(RUN);
    expect(n.point).toMatchObject({ stop_trigger: '49.60', target2: '51.10' });
    expect(n.override).toEqual({ stop_trigger: '49.60', target2: '51.10', terms_digest: n.point!.terms_digest });
    for (let i = 0; i < 20; i++) negotiationOf(RUN).nudge('stop', 1);
    expect(negotiationOf(RUN).point?.stop_trigger).toBe('49.95');
    for (let i = 0; i < 20; i++) negotiationOf(RUN).nudge('t2', -1);
    expect(negotiationOf(RUN).point?.target2).toBe('50.90');
    await flush();
    expect(grid).toHaveBeenCalledTimes(1);
  });

  test('returning to the crew value clears the draft', async () => {
    await registered();
    negotiationOf(RUN).setDraft('stop', '49.55');
    expect(negotiationOf(RUN).draft).not.toBeNull();
    negotiationOf(RUN).setDraft('stop', '49.50');
    expect(negotiationOf(RUN).draft).toBeNull();
    expect(negotiationOf(RUN).override).toBeNull();
    expect(sessionStorage.getItem(storageKey)).toBeNull();
  });

  // deviation: room-plan-draft-session
  test('the draft round-trips through sessionStorage, and a new digest drops the old key', async () => {
    await registered();
    negotiationOf(RUN).setDraft('t2', '51.20');
    expect(JSON.parse(sessionStorage.getItem(storageKey)!)).toEqual({ stop: '49.50', target2: '51.20' });
    // a reload: the module mirror is gone, the session keeps the draft
    resetNegotiationKeepingStorage();
    await registered();
    expect(negotiationOf(RUN).point).toMatchObject({ target2: '51.20' });
    registerDecision(key({ proposalDigest: 'b'.repeat(64), seq: 2 }));
    expect(sessionStorage.getItem(storageKey)).toBeNull();
  });

  test('a draft missing from a refetched grid is dropped and announced', async () => {
    await registered();
    negotiationOf(RUN).setDraft('stop', '49.95');
    grid.mockImplementation(async () => {
      const g = fixtureGrid();
      return { ...g, points: g.points.filter((p) => p.stop_trigger !== '49.95') };
    });
    registerDecision(key({ seq: 2 }));
    await flush();
    expect(negotiationOf(RUN).draft).toBeNull();
    expect(said).toContain(DRAFT_CLEARED);
  });

  test('a batch of events costs one GET, and so does a mandate revision change', async () => {
    await registered();
    for (let seq = 2; seq < 8; seq++) registerDecision(key({ seq }));
    await flush();
    expect(grid).toHaveBeenCalledTimes(2);
    registerDecision(key({ seq: 7, mandateRevision: 2 }));
    await flush();
    expect(grid).toHaveBeenCalledTimes(3);
  });

  test('a stored draft with no grid yet is pending', async () => {
    sessionStorage.setItem(storageKey, JSON.stringify({ stop: '49.60', target2: '51.10' }));
    let release!: () => void;
    grid.mockImplementation(() => new Promise((done) => (release = () => done(fixtureGrid()))));
    registerDecision(key());
    expect(negotiationOf(RUN).draftPending).toBe(true);
    await flush();
    release();
    await flush();
    expect(negotiationOf(RUN).draftPending).toBe(false);
    expect(negotiationOf(RUN).override?.stop_trigger).toBe('49.60');
  });

  test('leaving pending_approval clears the draft', async () => {
    await registered();
    negotiationOf(RUN).setDraft('stop', '49.60');
    registerDecision(key({ pending: false, seq: 2 }));
    expect(sessionStorage.getItem(storageKey)).toBeNull();
  });
});

describe('applyPlanEdit (Ask)', () => {
  test('an exact grid price sets the draft, with no extra read and no approve', async () => {
    await registered();
    const r = applyPlanEdit(RUN, 'stop', '49.60');
    expect(r).toMatchObject({ ok: true, point: { stop_trigger: '49.60' } });
    expect(negotiationOf(RUN).draft).toEqual({ stop: '49.60', target2: '51.10' });
    await flush();
    expect(grid).toHaveBeenCalledTimes(1);
  });
  test('off the grid or out of bounds changes nothing and returns the resolution', async () => {
    await registered();
    const off = applyPlanEdit(RUN, 'stop', '49.62');
    expect(off).toMatchObject({ ok: false, resolution: { reason: 'off_grid', nearest: { stop_trigger: '49.60' } } });
    const out = applyPlanEdit(RUN, 'stop', '48');
    expect(out).toMatchObject({ ok: false, resolution: { reason: 'out_of_bounds', bound: 'min' } });
    expect(negotiationOf(RUN).draft).toBeNull();
  });
  test('t2 without a second target returns a reason', async () => {
    grid.mockImplementation(async () => noTargetGrid());
    await registered();
    const r = applyPlanEdit(RUN, 't2', '51.10');
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.reason).toMatch(/no second target/);
  });
  test('no grid: a reason, never a clamp', () => {
    expect(applyPlanEdit('unknown-run', 'stop', '49.60')).toMatchObject({ ok: false, resolution: null });
  });
});

/** a fresh page in the same tab: module state gone, sessionStorage kept */
function resetNegotiationKeepingStorage() {
  const saved = Object.entries(sessionStorage);
  resetNegotiation();
  for (const [k, v] of saved) sessionStorage.setItem(k, v);
}
