/**
 * The pure readers of slice D (crew state, phases, thoughts, handoffs, the card inversion) and `useRunEvidence`.
 * `crewStateAt` is checked against the reference's own `stOf`, evaluated in the Ennead_8 mock on the same run.
 */
import { act, renderHook, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, test, vi } from 'vitest';
import { api } from '../../../api/client';
import {
  busyRolesAt,
  cardsBySeq,
  cardsFor,
  crewStateAt,
  evidenceSections,
  handoffsAt,
  phaseAt,
  thoughtsAt,
  useRunEvidence,
} from '../../../room/views/viewData';
import { ennead } from '../../ennead-ref';
import { card, handoff, seededRoom, thought, withExtras } from './fixtures';

const ROLES = [0, 1, 2, 3, 4, 5, 6, 7, 8, -1, -2];
const BARS = [0, 5, 10, 13, 20, 23];

describe('crewStateAt', () => {
  test('equals the reference stOf on the fixture lanes at bars 0, 5, 10, 13, 20, 23', async () => {
    const page = await ennead({ route: 'room' });
    const ref = (page.dom.window as unknown as { eval(c: string): string }).eval(`(() => {
      const r = currentRun(), lanes = laneData(r);
      const stOf = (role, sh) => { const l = lanes.find(x => x.role === role); if (!l) return 'queued'; const f = l.segs[0];
        if (!f || f[0] > sh) return 'queued'; let s = sh >= l.done ? 'done' : 'idle';
        l.segs.forEach(g => { if (sh >= g[0] && sh < g[1]) s = g[2] }); return s };
      return JSON.stringify(${JSON.stringify(BARS)}.map(sh => ${JSON.stringify(ROLES)}.map(ro => stOf(ro, sh))));
    })()`);
    page.close();
    const d = await seededRoom('paper');
    const app = BARS.map((sh) => ROLES.map((ro) => crewStateAt(d, ro, sh)));
    expect(app).toEqual(JSON.parse(ref));
  }, 30_000);

  test('falls back to the server crew when the run has no lanes (Market)', async () => {
    const d = await seededRoom('paper');
    const m = withExtras({ ...d, lanes: [] }, { crew: [{ role: 1, state: 'think' }, { role: 5, state: 'done' }, { role: 2, state: 'bogus' }] });
    expect(crewStateAt(m, 1, 3)).toBe('think');
    expect(crewStateAt(m, 5, 3)).toBe('done');
    expect(crewStateAt(m, 2, 3)).toBe('queued');
    expect(crewStateAt(m, 7, 3)).toBe('queued');
    expect(busyRolesAt(m, 3)).toEqual([1]);
  });
});

describe('phaseAt', () => {
  test('the last started phase at or before the bar, else the first; planned phases skipped', async () => {
    const d = await seededRoom('paper');
    const x = {
      ...d,
      phases: [
        { start: 0, end: 7, name: 'Research', started: true },
        { start: 7, end: 11, name: 'Decide', started: true },
        { start: 11, end: 14, name: 'Enter', started: true },
        { start: 14, end: 24, name: 'Manage', started: false },
      ],
    };
    expect(phaseAt(x, 0)).toBe('Research');
    expect(phaseAt(x, 7)).toBe('Decide');
    expect(phaseAt(x, 20)).toBe('Enter');
    expect(phaseAt({ ...x, phases: [] }, 3)).toBe('');
  });
});

describe('thoughtsAt / handoffsAt', () => {
  test('filter bar <= sh only, in server order, keeping roles -1 and -2', async () => {
    const d = withExtras(await seededRoom('paper'), {
      thoughts: [thought(1, 2, 0, 'a'), thought(2, 10, -2, 'b'), thought(3, 11, -1, 'c'), thought(4, 4, 1, 'd')],
      handoffs: [handoff(0, 1, 3, 'x'), handoff(6, -2, 10, 'y'), handoff(-2, -1, 11, 'z')],
    });
    expect(thoughtsAt(d, 10).map((t) => t.text)).toEqual(['a', 'b', 'd']);
    expect(thoughtsAt(d, 23).map((t) => t.role)).toEqual([0, -2, -1, 1]);
    expect(handoffsAt(d, 10).map((h) => h.label)).toEqual(['x', 'y']);
    expect(handoffsAt(d, 11).map((h) => h.to)).toEqual([1, -2, -1]);
    const bare = await seededRoom('paper');
    expect(thoughtsAt(withExtras(bare, { thoughts: null }), 23)).toEqual([]);
    expect(handoffsAt(withExtras(bare, { handoffs: undefined }), 23)).toEqual([]);
  });
});

describe('cardsBySeq', () => {
  test('inverts event_seqs: one card under two rows, a row with two cards', () => {
    const a = card({ event_seqs: [11, 12] });
    const b = card({ event_seqs: [12] });
    const c = card({ event_seqs: [] });
    const m = cardsBySeq([a, b, c]);
    expect(m.get(11)).toEqual([a]);
    expect(m.get(12)).toEqual([a, b]);
    expect(m.size).toBe(2);
    expect(cardsFor([a, b, c], { seq: 12 })).toEqual([a, b]);
  });
  test('sections in the fixed order, server order inside a section, symbol in the why title', () => {
    const a = card({ section: 'plan' });
    const b = card({ section: 'why' });
    const c = card({ section: 'plan' });
    const s = evidenceSections([a, b, c], 'ORLN');
    expect(s.map((x) => x.key)).toEqual(['setup', 'why', 'tradable', 'payoff', 'strategy', 'risk', 'plan', 'order', 'manage', 'exit']);
    expect(s[1]!.title).toBe('Why ORLN, and why now');
    expect(s[6]!.items).toEqual([a, c]);
  });
});

describe('useRunEvidence', () => {
  const original = (api as Record<string, unknown>).getRunEvidence;
  afterEach(() => {
    (api as Record<string, unknown>).getRunEvidence = original;
  });
  const install = (impl: (p: { runId: string; bar?: number }) => Promise<unknown>) => {
    const fn = vi.fn(impl);
    (api as Record<string, unknown>).getRunEvidence = fn;
    return fn;
  };

  test('omits bar while following, passes it while replaying', async () => {
    const one = card();
    const fn = install(async () => ({ run_id: 'r', as_of_bar: 5, cards: [one] }));
    const { result, rerender } = renderHook(({ bar }: { bar?: number }) => useRunEvidence('r', bar, { seq: 1 }), { initialProps: {} });
    await waitFor(() => expect(result.current.cards).toEqual([one]));
    expect(result.current.runSource).toBeNull();
    expect(fn.mock.calls[0]![0]).toEqual({ runId: 'r' });
    rerender({ bar: 7 });
    await waitFor(() => expect(fn).toHaveBeenCalledTimes(2));
    expect(fn.mock.calls[1]![0]).toEqual({ runId: 'r', bar: 7 });
  });

  test('refetches when last_seq changes', async () => {
    const fn = install(async () => ({ run_id: 'r', as_of_bar: 5, cards: [] }));
    const { rerender } = renderHook(({ seq }: { seq: number }) => useRunEvidence('r', undefined, { seq }), { initialProps: { seq: 1 } });
    await waitFor(() => expect(fn).toHaveBeenCalledTimes(1));
    rerender({ seq: 1 });
    rerender({ seq: 2 });
    await waitFor(() => expect(fn).toHaveBeenCalledTimes(2));
  });

  test('a stale response is dropped', async () => {
    const slow = card({ title: 'slow' });
    const fast = card({ title: 'fast' });
    let release: (v: unknown) => void = () => {};
    install((p) =>
      p.bar === 3 ? new Promise((done) => (release = done)) : Promise.resolve({ run_id: 'r', as_of_bar: 4, cards: [fast] }),
    );
    const { result, rerender } = renderHook(({ bar }: { bar: number }) => useRunEvidence('r', bar), { initialProps: { bar: 3 } });
    rerender({ bar: 4 });
    await waitFor(() => expect(result.current.cards).toEqual([fast]));
    await act(async () => release({ run_id: 'r', as_of_bar: 3, cards: [slow] }));
    expect(result.current.cards).toEqual([fast]);
  });

  test('enabled: false sends no request and returns no cards', async () => {
    const fn = install(async () => ({ run_id: 'r', as_of_bar: 5, cards: [card()] }));
    const { result } = renderHook(() => useRunEvidence('r', undefined, { enabled: false }));
    await act(() => new Promise((done) => setTimeout(done, 5)));
    expect(fn).not.toHaveBeenCalled();
    expect(result.current).toEqual({ cards: [], runSource: null, loading: false, error: null });
  });

  test('an error leaves no cards and reports it', async () => {
    install(async () => {
      throw new Error('boom');
    });
    const { result } = renderHook(() => useRunEvidence('r'));
    await waitFor(() => expect(result.current.error).toBeInstanceOf(Error));
    expect(result.current.cards).toEqual([]);
  });
});
