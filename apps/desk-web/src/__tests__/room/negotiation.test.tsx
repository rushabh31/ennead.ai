// @vitest-environment jsdom
/** The drag handles over the grid: zero requests per move, the states without handles, the draft before the grid. */
import { act, fireEvent, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, test, vi } from 'vitest';
import type { Mock } from '../../mocks';
import * as announce from '../../shell/announce';
import { DRAFT_CLEARED } from '../../room/negotiation';
import { setUi } from '../../room/uiState';
import { markWritten } from '../../state/reads';
import { $, click, renderRoom, settled, tick } from './helpers';

const paused = (m: Mock) => m.world!.runs.forEach((r) => (r.paused = true));
const requests = (m: Mock) => m.calls.length;
const handles = () => [...document.querySelectorAll('#tv .drag')].map((h) => h.id);

/** jsdom lays nothing out: give the plot a 400px-tall box so a pointer position maps to a price */
function layOut() {
  const plot = $('#tv .plot');
  plot.getBoundingClientRect = () => ({ top: 0, left: 0, height: 400, width: 800, bottom: 400, right: 800, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect;
}
/** the y of a price in the mock's 49.30–51.30 scale on a 400px plot */
const yOf = (price: number) => ((51.3 - price) / 2) * 400;

afterEach(() => vi.restoreAllMocks());

describe('dragging the plan', { timeout: 20_000 }, () => {
  test('a drag snaps to grid points with no request, and announces once on release', async () => {
    const said: string[] = [];
    vi.spyOn(announce, 'announce').mockImplementation((m) => void said.push(m));
    const { mock } = await renderRoom({ prepare: paused });
    layOut();
    const before = requests(mock);
    const h = $('#drag-stop');
    await act(async () => void fireEvent.pointerDown(h, { pointerId: 1, clientY: yOf(49.5) }));
    expect(h.className).toBe('drag stop dragging');
    for (let i = 0; i < 50; i++) {
      await act(async () => void fireEvent.pointerMove($('#drag-stop'), { pointerId: 1, clientY: yOf(49.5 + (i % 10) * 0.01) }));
      await act(() => new Promise<void>((done) => requestAnimationFrame(() => done())));
    }
    await act(async () => void fireEvent.pointerUp($('#drag-stop'), { pointerId: 1, clientY: yOf(49.71) }));
    await tick();
    expect($('#drag-stop').getAttribute('aria-label')).toContain('Stop at 49.70.');
    expect($('#drag-stop').className).toBe('drag stop');
    expect($('.callcard .quad em').textContent).toBe('crew proposed $49.50');
    expect(requests(mock)).toBe(before);
    expect(said.filter((s) => s.startsWith('Stop $49.70. Planned loss'))).toHaveLength(1);
  });

  test('ArrowUp twenty times stops at the top of the grid; back to the crew clears the draft', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    const before = requests(mock);
    for (let i = 0; i < 20; i++) await act(async () => void fireEvent.keyDown($('#drag-stop'), { key: 'ArrowUp' }));
    expect($('#drag-stop').getAttribute('aria-label')).toContain('Stop at 49.95.');
    for (let i = 0; i < 9; i++) await act(async () => void fireEvent.keyDown($('#drag-stop'), { key: 'ArrowDown' }));
    expect($('#drag-stop').getAttribute('aria-label')).toContain('Stop at 49.50.');
    expect($('.callcard').textContent).not.toContain('crew proposed');
    expect(Object.keys(sessionStorage).filter((k) => k.startsWith('desk.planDraft:'))).toEqual([]);
    expect(requests(mock)).toBe(before);
  });
});

describe('where there are no handles', { timeout: 20_000 }, () => {
  test('pending in Live: stop and target 2', async () => {
    await renderRoom({ prepare: paused });
    expect(handles()).toEqual(['drag-stop', 'drag-t2']);
  });
  test('scrubbed back, or outside the Live view', async () => {
    await renderRoom({ prepare: paused });
    fireEvent.change($('#scrub'), { target: { value: '8' } });
    await tick();
    expect(handles()).toEqual([]);
    await click($('#tfollow'));
    expect(handles()).toHaveLength(2);
    await act(async () => setUi({ roomView: 'story' }));
    expect(handles()).toEqual([]);
  });
  test('an auto-authorized or answered run', async () => {
    await renderRoom({
      prepare: (m) => {
        m.approveSeed();
        m.advance(12);
        paused(m);
      },
    });
    expect(handles()).toEqual([]);
  });
  // deviation: room-plan-not-editable
  test('a grid the server says is not editable: a dim reason, no handles', async () => {
    await renderRoom({
      prepare: (m) => {
        paused(m);
        m.override('getPlanOptions', (g: any) => ({ ...g, editable: false, not_editable_reason: 'The plan is locked while the quote refreshes.' }));
      },
    });
    expect(handles()).toEqual([]);
    expect($('.callcard').textContent).toContain('The plan is locked while the quote refreshes.');
  });
  // deviation: room-plan-no-target2
  test('a strategy without a final target: the stop handle only', async () => {
    await renderRoom({
      prepare: (m) => {
        paused(m);
        m.override('getPlanOptions', (g: any) => {
          const keep = (p: any) => ({ ...p, target2: null, reward_target2: null, reward_rest: null, rest_kind: 'none' });
          return { ...g, bounds: { ...g.bounds, target2: null }, crew: keep(g.crew), points: g.points.filter((p: any) => p.target2 === g.crew.target2).map(keep) };
        });
      },
    });
    expect(handles()).toEqual(['drag-stop']);
  });
});

describe('a stored draft before the grid', { timeout: 20_000 }, () => {
  // deviation: room-plan-draft-pending-grid
  test('Approve waits for the grid; a draft the grid resolves enables it', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    await act(async () => void fireEvent.keyDown($('#drag-t2'), { key: 'ArrowUp' }));
    const stored = Object.entries(sessionStorage).filter(([k]) => k.startsWith('desk.planDraft:'));
    expect(stored).toHaveLength(1);
    // a fresh page in the same tab: the grid is held, the draft is in the session
    const release = mock.hold('getPlanOptions');
    await renderRoom({ mock, settle: false, prepare: () => stored.forEach(([k, v]) => sessionStorage.setItem(k, v)) });
    await waitFor(() => expect(document.querySelector('.callcard')).not.toBeNull());
    expect($('.callcard .callbtn.yes')).toHaveProperty('disabled', true);
    expect($('.callcard').textContent).not.toContain('crew proposed');
    release();
    await settled(mock);
    await waitFor(() => expect($('.callcard .callbtn.yes')).toHaveProperty('disabled', false));
    expect($('.callcard').textContent).toContain('crew proposed');
  });

  // deviation: room-plan-draft-cleared
  test('a draft the grid no longer has is dropped and announced', async () => {
    const said: string[] = [];
    vi.spyOn(announce, 'announce').mockImplementation((m) => void said.push(m));
    const { mock } = await renderRoom({ prepare: paused });
    await act(async () => void fireEvent.keyDown($('#drag-stop'), { key: 'ArrowUp' }));
    const stored = Object.entries(sessionStorage).filter(([key]) => key.startsWith('desk.planDraft:'));
    expect(stored).toHaveLength(1);
    mock.override('getPlanOptions', (g: any) => ({ ...g, points: g.points.filter((p: any) => p.stop_trigger !== '49.55') }));
    await renderRoom({ mock, prepare: () => stored.forEach(([key, v]) => sessionStorage.setItem(key, v)) });
    await settled(mock);
    await waitFor(() => expect(said).toContain(DRAFT_CLEARED));
    expect($('.callcard .callbtn.yes')).toHaveProperty('disabled', false);
    expect($('.callcard').textContent).not.toContain('crew proposed');
  });
});

describe('server-only plan states', { timeout: 20_000 }, () => {
  // deviation: room-plan-grid-error
  test('a grid read that fails: the server message in a bad Notice, no handles, the crew approval allowed', async () => {
    await renderRoom({
      prepare: (m) => {
        paused(m);
        m.failNext('getPlanOptions', 503, 'UNAVAILABLE', 'Plan options are unavailable right now.');
      },
    });
    expect(handles()).toEqual([]);
    expect($('.callcard .notice').textContent).toContain('Plan options are unavailable right now.');
    expect($('.callcard .callbtn.yes')).toHaveProperty('disabled', false);
  });

  // deviation: room-plan-reward-rest
  test('a rest leg that is the trailing exit: the third segment and its text use reward_rest', async () => {
    await renderRoom({
      prepare: (m) => {
        paused(m);
        m.override('getPlanOptions', (g: any) => {
          const trail = (p: any) => ({ ...p, target2: null, reward_target2: null, reward_rest: '8.55', rest_kind: 'trailing_exit', reward_total: '26.55' });
          return { ...g, bounds: { ...g.bounds, target2: null }, crew: trail(g.crew), points: g.points.filter((p: any) => p.target2 === g.crew.target2).map(trail) };
        });
      },
    });
    expect($('.callcard .rr + .row').textContent).toBe('−$24.80+$18.00 at T1 · +$8.55 on the trailing exit');
    expect(document.querySelectorAll('.callcard .rr i')).toHaveLength(3);
    expect($('.callcard .rr').getAttribute('aria-label')).toBe('Planned loss $24.80 against $26.55 if both targets fill');
  });

  // deviation: room-plan-noise-threshold
  test('a stop of 49.60 draws the server’s recent-range objection (threshold 49.54), and the vote count follows', async () => {
    await renderRoom({ prepare: paused });
    for (let i = 0; i < 2; i++) await act(async () => void fireEvent.keyDown($('#drag-stop'), { key: 'ArrowUp' }));
    expect($('#drag-stop').getAttribute('aria-label')).toContain('Stop at 49.60.');
    expect($('.callcard .issues').textContent).toContain(
      'Technical analyst: A stop at $49.60 sits inside the range of the last ten candles. Ordinary noise could trigger it before the thesis plays out.',
    );
    expect($('.callcard .votes + .dim').textContent).toBe('5 support · 2 object · 2 on standby');
  });
});


describe('grid reads on the shared reads layer', { timeout: 30_000 }, () => {
  test('a 429 on the grid recovers on its own after Retry-After', async () => {
    const { mock } = await renderRoom({
      prepare: (m) => {
        paused(m);
        m.failNext('getPlanOptions', 429, 'RATE_LIMITED', 'Too many requests.');
      },
    });
    expect(handles()).toEqual([]);
    const first = mock.calls.filter((c) => c.operation === 'getPlanOptions').length;
    await waitFor(() => expect(handles()).toEqual(['drag-stop', 'drag-t2']), { timeout: 12_000 });
    expect(mock.calls.filter((c) => c.operation === 'getPlanOptions').length).toBeGreaterThan(first);
    expect($('.callcard').textContent).not.toContain('Too many requests.');
  });

  test('a person’s write (a pause or resume) re-reads the grid: Approve comes back after Resume', async () => {
    const paused2 = { on: true };
    const { mock } = await renderRoom({
      prepare: (m) => {
        paused(m);
        m.override('getPlanOptions', (g: any) => {
          if (!paused2.on) return g;
          const gate = { code: 'GATE', role: 6, blocking: true, gate: 'MANDATE_PAUSED', text: 'This mandate is paused.' };
          const shut = (p: any) => ({ ...p, issues: [...p.issues, gate], blocking: true });
          return { ...g, crew: shut(g.crew), points: g.points.map(shut) };
        });
      },
    });
    expect($('.callcard .callbtn.yes')).toHaveProperty('disabled', true);
    const reads = mock.calls.filter((c) => c.operation === 'getPlanOptions').length;
    paused2.on = false;
    await act(async () => markWritten());
    await settled(mock);
    expect(mock.calls.filter((c) => c.operation === 'getPlanOptions').length).toBeGreaterThan(reads);
    await waitFor(() => expect($('.callcard .callbtn.yes')).toHaveProperty('disabled', false));
  });
});

describe('a 412 conflict waiting for the fresh grid', { timeout: 30_000 }, () => {
  test('the handles go and edits are refused until the refetch lands; Approve sends the fresh point', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    await act(async () => void fireEvent.keyDown($('#drag-t2'), { key: 'ArrowUp' }));
    const fresh = {
      ...(await (await mock.fetch(`/v1/decisions/${mock.world!.runs[0]!.decisionId}/plan-options`)).json()).points.find(
        (p: any) => p.stop_trigger === '49.50' && p.target2 === '51.15',
      ),
      planned_loss: '24.90',
      terms_digest: 'f'.repeat(64),
    };
    mock.failNext('approveDecision', 412, 'PRECONDITION_FAILED', 'The terms changed. Review them and approve again.', { current: fresh });
    const release = mock.hold('getPlanOptions');
    await click($('.callcard .callbtn.yes'));
    await waitFor(() => expect($('.callcard').textContent).toContain('−$24.90'));
    // no handle to move while the stale grid is all there is
    expect(handles()).toEqual([]);
    // an edit from elsewhere (Ask) is refused and the fresh point stays
    const { applyPlanEdit } = await import('../../room/negotiation');
    const r = applyPlanEdit(mock.seedRunId, 'stop', '49.60');
    expect(r.ok).toBe(false);
    expect($('.callcard').textContent).toContain('−$24.90');
    await click($('.callcard .callbtn.yes'));
    await waitFor(() => expect(mock.calls.filter((c) => c.operation === 'approveDecision')).toHaveLength(2));
    const second = mock.calls.filter((c) => c.operation === 'approveDecision')[1]!;
    expect((second.body as { plan_override: { terms_digest: string } }).plan_override.terms_digest).toBe('f'.repeat(64));
    release();
    await settled(mock);
  });
});
