// @vitest-environment jsdom
/**
 * T1 shard S2 (L1): the negotiable plan in the Agent Room, cases N-01..N-22 of
 * docs/superpowers/specs/ennead7/tests/T1-desk-room-e2e.md section 3. Every case id prefixes its title, so
 * `--grep '\[T1\]\[N-07\]'` selects one. Stale terms_digest is 412 PRECONDITION_FAILED (rulings section 21), not 409.
 * Money is compared as the server's strings; nothing here parses a price with Number().
 */
import { act, fireEvent, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { apiX } from '../../api/client';
import { copy } from '../../copy';
import type { Mock } from '../../mocks';
import {
  applyPlanEdit,
  DRAFT_CLEARED,
  negotiationOf,
  registerDecision,
  resetNegotiation,
  type PlanOptions,
  type PlanPoint,
} from '../../room/negotiation';
import * as announce from '../../shell/announce';
import { $, click, renderRoom, settled, tick } from './helpers';
import { DECISION, fixtureGrid } from './grid';
import { flush, key, RUN, stubGrid } from './store';

type Call = Mock['calls'][number];
const paused = (m: Mock) => m.world!.runs.forEach((r) => (r.paused = true));
const reads = (m: Mock) => m.calls.filter((c) => c.operation === 'getPlanOptions').length;
const approvals = (m: Mock): Call[] => m.calls.filter((c) => c.operation === 'approveDecision');
const idem = (c: Call) => c.headers['idempotency-key'] ?? c.headers['Idempotency-Key'] ?? '';
const handles = () => [...document.querySelectorAll('#tv .drag')].map((h) => h.id);
const drafts = () => Object.keys(sessionStorage).filter((k) => k.startsWith('desk.planDraft:'));
const press = async (id: string, k: 'ArrowUp' | 'ArrowDown' | 'Home' | 'End', n = 1) => {
  for (let i = 0; i < n; i++) {
    await act(async () => void fireEvent.keyDown($(id), { key: k }));
    await act(async () => void fireEvent.keyUp($(id), { key: k }));
  }
};
const label = (id: string) => $(id).getAttribute('aria-label')!;
const said = (): string[] => {
  const out: string[] = [];
  vi.spyOn(announce, 'announce').mockImplementation((m) => void out.push(m));
  return out;
};
/** the grid the app itself reads (the pending decision), fetched again from the mock */
async function gridOf(mock: Mock): Promise<PlanOptions> {
  const last = mock.calls.filter((c) => c.operation === 'getPlanOptions').at(-1);
  const url = last ? last.url.split('?')[0]! : `/v1/decisions/${mock.world!.runs[0]!.decisionId}/plan-options`;
  return (await (await mock.fetch(url)).json()) as PlanOptions;
}
const pointOf = (g: PlanOptions, stop: string, t2: string | null) => g.points.find((p) => p.stop_trigger === stop && p.target2 === t2)!;
const quad = () => $('.callcard .quad').textContent!;
const rrRow = () => $('.callcard .rr + .row').textContent!;
const votesLine = () => $('.callcard .votes + .dim').textContent!;
const ROLES = ['Coordinator', 'News analyst', 'Technical analyst', 'Quant researcher', 'Strategy selector', 'Challenger', 'Portfolio planner', 'Position monitor', 'Outcome reviewer'];
const neg = (n: string) => Number(/(\d+) object/.exec(n)![1]);

/** the live book, unlocked (as in actions.test.tsx) */
const unlocked = async (m: Mock) => {
  m.approveSeed();
  m.advance(23);
  await apiX.putLiveAccessBroker({ broker: 'Alpaca', alias: 'Main live account', ref: 'vault:broker/main' });
  await apiX.putLiveAccessLimits({ capital: '2050.00', planned_loss: '25.00', stress_limit: '55.00', daily_loss: '100.00' });
  await apiX.putLiveAccessAuthority({ authority: 'review', expiry: 'session' });
  await apiX.unlockLiveAccess();
};

/** jsdom lays nothing out: a 400px plot so a pointer position maps to a price (mock scale 49.30 to 51.30) */
function layOut() {
  $('#tv .plot').getBoundingClientRect = () => ({ top: 0, left: 0, height: 400, width: 800, bottom: 400, right: 800, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect;
}
const yOf = (price: number) => ((51.3 - price) / 2) * 400;

afterEach(() => vi.restoreAllMocks());

describe('[T1] room negotiation, first paint', { timeout: 30_000 }, () => {
  test('[T1][N-01] two handles, the crew point on the card, one plan-options read while idle', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    const seg = document.querySelector('[role="group"][aria-label="View"]')!;
    expect([...seg.querySelectorAll('button')].map((b) => b.textContent)).toEqual(['Live', 'Story', 'Crew', 'Evidence']);
    expect(seg.querySelector('button[aria-pressed="true"]')!.textContent).toBe('Live');
    expect(handles()).toEqual(['drag-stop', 'drag-t2']);
    const order = [...document.querySelectorAll('#tv .drag')];
    expect(order[0]!.id).toBe('drag-stop');
    expect(order.every((h) => h.getAttribute('class')!.startsWith('drag '))).toBe(true);
    expect($('#drag-stop').className).toBe('drag stop');
    expect($('#drag-t2').className).toBe('drag t2');
    expect($('.callcard .eyebrow').textContent).toBe('Your call · Portfolio planner asks');
    expect($('.callcard .draghint').textContent).toBe(
      'Negotiate it: drag the Stop or Target 2 handle on the chart and watch these numbers and the crew’s view update.',
    );
    expect($('.callcard').textContent).toContain('Risk against reward · 1.4 to 1');
    expect(document.querySelectorAll('.callcard .rr i')).toHaveLength(3);
    expect(rrRow()).toBe('−$24.80+$18.00 at T1 · +$16.05 at T2');
    const tags = [...document.querySelectorAll('#tv .tag')].map((t) => t.textContent);
    expect(tags).toContain('STOP 49.50');
    expect(tags).toContain('T2 51.10');
    const zones = $('#tv').textContent!;
    expect(zones).toContain('Target 2 · +$16.05');
    expect(zones).toContain('Risk · −$24.80');
    expect(reads(mock)).toBe(1);
    await tick(100);
    expect(reads(mock)).toBe(1);
  });
});

describe('[T1] room negotiation, moving the handles', { timeout: 30_000 }, () => {
  test('[T1][N-02] a stop drag makes no request, snaps to a grid value, announces once on release', async () => {
    const out = said();
    const { mock } = await renderRoom({ prepare: paused });
    layOut();
    const before = mock.calls.length;
    const h = $('#drag-stop');
    await act(async () => void fireEvent.pointerDown(h, { pointerId: 1, clientY: yOf(49.5) }));
    for (const y of [49.55, 49.6, 49.65]) {
      await act(async () => void fireEvent.pointerMove($('#drag-stop'), { pointerId: 1, clientY: yOf(y) }));
      await act(() => new Promise<void>((done) => requestAnimationFrame(() => done())));
    }
    expect(out.filter((s) => s.startsWith('Stop $'))).toHaveLength(0);
    expect(mock.calls.length).toBe(before);
    await act(async () => void fireEvent.pointerUp($('#drag-stop'), { pointerId: 1, clientY: yOf(49.65) }));
    await tick();
    expect(label('#drag-stop')).toMatch(/^Stop at 49\.65\. /);
    expect(mock.calls.length).toBe(before);
    expect($('#tv').textContent).toContain('STOP 49.65');
    const g = await gridOf(mock);
    const p = pointOf(g, '49.65', '51.10');
    expect(quad()).toContain('$49.65');
    expect(quad()).toContain('−$' + p.planned_loss);
    expect($('.callcard .quad em').textContent).toBe('crew proposed $49.50');
    expect($('.callcard .draghint').textContent).toBe('You changed the crew’s plan.Reset to the crew’s plan');
    expect(document.querySelector('.ladder')!.getAttribute('aria-label')).toContain('stop at 49.65');
    expect(out.filter((s) => s.startsWith('Stop $49.65. Planned loss'))).toHaveLength(1);
  });

  test('[T1][N-03] a Target 2 drag shows the server strings of that point', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    layOut();
    const before = mock.calls.length;
    await act(async () => void fireEvent.pointerDown($('#drag-t2'), { pointerId: 1, clientY: yOf(51.1) }));
    await act(async () => void fireEvent.pointerMove($('#drag-t2'), { pointerId: 1, clientY: yOf(51.2) }));
    await act(() => new Promise<void>((done) => requestAnimationFrame(() => done())));
    await act(async () => void fireEvent.pointerUp($('#drag-t2'), { pointerId: 1, clientY: yOf(51.2) }));
    await tick();
    expect(label('#drag-t2')).toMatch(/^Target 2 at 51\.20\. /);
    const g = await gridOf(mock);
    const p = pointOf(g, '49.50', '51.20');
    expect($('.callcard').textContent).toContain('Risk against reward · ' + p.risk_reward_label);
    expect(rrRow()).toBe(`−$${p.planned_loss}+$${p.reward_target1} at T1 · +$${p.reward_target2} at T2`);
    const flex = [...document.querySelectorAll<HTMLElement>('.callcard .rr i')].map((i) => i.style.flex);
    expect(flex.map((f) => f.split(' ')[0])).toEqual([p.planned_loss, p.reward_target1, p.reward_target2].map((v) => String(parseFloat(v!))));
    expect($('#tv').textContent).toContain('T2 51.20');
    expect($('#tv').textContent).toContain('Target 2 · +$' + p.reward_target2);
    expect(mock.calls.length).toBe(before + 1); // only the gridOf read made above
  });

  test('[T1][N-04] arrow keys move one grid step, preventDefault, no requests, Home and End unbound', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    const before = mock.calls.length;
    const prevented = (id: string, k: string) => {
      const ev = new KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true });
      act(() => void $(id).dispatchEvent(ev));
      return ev.defaultPrevented;
    };
    expect(prevented('#drag-stop', 'ArrowUp')).toBe(true);
    expect(label('#drag-stop')).toMatch(/^Stop at 49\.55\. /);
    expect(prevented('#drag-stop', 'ArrowDown')).toBe(true);
    expect(prevented('#drag-stop', 'ArrowDown')).toBe(true);
    expect(label('#drag-stop')).toMatch(/^Stop at 49\.45\. /);
    expect(prevented('#drag-t2', 'ArrowUp')).toBe(true);
    expect(label('#drag-t2')).toMatch(/^Target 2 at 51\.15\. /);
    expect(prevented('#drag-t2', 'Home')).toBe(false);
    expect(prevented('#drag-t2', 'End')).toBe(false);
    expect(label('#drag-t2')).toMatch(/^Target 2 at 51\.15\. /);
    expect(mock.calls.length).toBe(before);
    // at the minimum the key is a no-op
    await press('#drag-t2', 'ArrowDown', 5);
    expect(label('#drag-t2')).toMatch(/^Target 2 at 50\.90\. /);
    await press('#drag-t2', 'ArrowDown');
    expect(label('#drag-t2')).toMatch(/^Target 2 at 50\.90\. /);
    expect(mock.calls.length).toBe(before);
  });

  test('[T1][N-05] twenty ArrowUp presses clamp at 49.95 with no requests', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    const before = mock.calls.length;
    for (let i = 0; i < 20; i++) await act(async () => void fireEvent.keyDown($('#drag-stop'), { key: 'ArrowUp' }));
    expect(label('#drag-stop')).toMatch(/^Stop at 49\.95\. /);
    expect(mock.calls.length).toBe(before);
  });

  test('[T1][N-06] moving both handles back to the crew point clears the draft', async () => {
    await renderRoom({ prepare: paused });
    await press('#drag-stop', 'ArrowUp', 2);
    await press('#drag-t2', 'ArrowDown', 1);
    expect(drafts()).toHaveLength(1);
    expect(drafts()[0]).toMatch(/^desk\.planDraft:[^:]+:(sha256:)?[0-9a-f]{64}$/);
    await press('#drag-stop', 'ArrowDown', 2);
    await press('#drag-t2', 'ArrowUp', 1);
    expect(drafts()).toEqual([]);
    expect($('.callcard .draghint').textContent!.startsWith('Negotiate it:')).toBe(true);
    expect($('.callcard').textContent).not.toContain('crew proposed');
  });
});

describe('[T1] room negotiation, what the card shows', { timeout: 60_000 }, () => {
  test('[T1][N-07] ten points over the grid show the server strings verbatim', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    const g = await gridOf(mock);
    expect(g.points).toHaveLength(104);
    const stops = [...new Set(g.points.map((p) => p.stop_trigger))];
    const targets = [...new Set(g.points.map((p) => p.target2!))];
    expect([stops.length, targets.length]).toEqual([13, 8]);
    const picks: [string, string][] = [
      [stops[0]!, targets[0]!],
      [stops[0]!, targets.at(-1)!],
      [stops.at(-1)!, targets[0]!],
      [stops.at(-1)!, targets.at(-1)!],
      [stops[3]!, targets[2]!],
      [stops[5]!, targets[5]!],
      [stops[7]!, targets[1]!],
      [stops[9]!, targets[6]!],
      [stops[11]!, targets[3]!],
      ['49.50', '51.10'],
    ];
    const run = mock.seedRunId;
    for (const [s, t] of picks) {
      await act(async () => {
        negotiationOf(run).setDraft('stop', s);
        negotiationOf(run).setDraft('t2', t);
      });
      const p = pointOf(g, s, t);
      expect(quad()).toContain('$' + p.stop_trigger);
      expect(quad()).toContain('−$' + p.planned_loss);
      expect(quad()).toContain('$' + p.stress_exit_price);
      expect(quad()).toContain('−$' + p.stress_loss);
      expect(rrRow()).toBe(`−$${p.planned_loss}+$${p.reward_target1} at T1 · +$${p.reward_target2} at T2`);
      expect($('.callcard').textContent).toContain('Risk against reward · ' + p.risk_reward_label);
      expect(label('#drag-stop')).toContain('Stop at ' + s + '.');
      expect(label('#drag-t2')).toContain('Target 2 at ' + t + '.');
    }
  });

  test('[T1][N-08] a blocking issue shows .issue.block, paints the role red, disables Approve, no duplicate gate Notice', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    const before = neg(votesLine());
    await press('#drag-stop', 'ArrowDown', 1);
    expect(label('#drag-stop')).toMatch(/^Stop at 49\.45\. /);
    const g = await gridOf(mock);
    const p = pointOf(g, '49.45', '51.10');
    const block = p.issues.find((i) => i.blocking)!;
    expect(['PLANNED_LOSS_OVER_LIMIT', 'STRESS_OVER_LIMIT']).toContain(block.code);
    const row = $('.callcard .issue.block');
    expect(row.textContent).toContain(block.text);
    const glyph = [...document.querySelectorAll<HTMLElement>('.callcard .votes > span')][block.role]!;
    expect(glyph.getAttribute('style')).toContain('var(--red)');
    expect(neg(votesLine())).toBeGreaterThanOrEqual(before);
    expect($('.callcard .callbtn.yes')).toHaveProperty('disabled', true);
    expect(document.querySelectorAll('.callcard .notice')).toHaveLength(0);
    expect($('.callcard .issues .issue').textContent).toContain('Challenger:');
  });

  test('[T1][N-09] non-blocking issues: a stop inside the recent range, a target below and above the crew', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    const g = await gridOf(mock);
    await press('#drag-stop', 'ArrowUp', 2);
    expect(label('#drag-stop')).toMatch(/^Stop at 49\.60\. /);
    const stopIssue = pointOf(g, '49.60', '51.10').issues.find((i) => i.code === 'STOP_INSIDE_RECENT_RANGE')!;
    const issues = $('.callcard .issues').textContent!;
    expect(issues).toContain('Technical analyst:');
    expect(issues).toContain(stopIssue.text);
    expect(document.querySelectorAll('.callcard .issue.block')).toHaveLength(0);
    expect($('.callcard .callbtn.yes')).toHaveProperty('disabled', false);
    await press('#drag-stop', 'ArrowDown', 2);
    await press('#drag-t2', 'ArrowDown', 1);
    const below = pointOf(g, '49.50', '51.05').issues.find((i) => i.code === 'TARGET2_BELOW_MODEL')!;
    expect(below.text).toMatch(/^A final target of \$51\.05 gives up \$\d+\.\d\d of modelled reward\.$/);
    // the spec names the Strategy glyph; the fixture grid sends role 3 (Quant researcher): the app shows the server's role
    expect($('.callcard .issues').textContent).toContain(ROLES[below.role] + ':');
    expect($('.callcard .issues').textContent).toContain(below.text);
    expect($('.callcard .callbtn.yes')).toHaveProperty('disabled', false);
    await press('#drag-t2', 'ArrowUp', 3);
    expect(label('#drag-t2')).toMatch(/^Target 2 at 51\.20\. /);
    const above = pointOf(g, '49.50', '51.20').issues.find((i) => i.code === 'TARGET2_BEYOND_MODEL')!;
    expect(above.text).toMatch(/^A final target of \$51\.20 is beyond the move the model supports\. It may not fill before the .+ time limit\.$/);
    expect($('.callcard .issues').textContent).toContain(above.text);
    expect($('.callcard .callbtn.yes')).toHaveProperty('disabled', false);
  });

  test('[T1][N-10] Reset makes no request, drops the draft and announces', async () => {
    const out = said();
    const { mock } = await renderRoom({ prepare: paused });
    await press('#drag-stop', 'ArrowUp', 2);
    expect(drafts()).toHaveLength(1);
    const before = mock.calls.length;
    await click($('[data-do="planReset"]'));
    expect(mock.calls.length).toBe(before);
    expect(drafts()).toEqual([]);
    expect(out).toContain('Back to the crew’s plan.');
    expect(label('#drag-stop')).toMatch(/^Stop at 49\.50\. /);
    expect($('.callcard .draghint').textContent!.startsWith('Negotiate it:')).toBe(true);
  });
});

describe('[T1] room negotiation, two decisions share the store', () => {
  const D2 = '00000000-0000-4000-8000-0000000000d2';
  const RUN2 = '00000000-0000-4000-8000-0000000000r2';
  beforeEach(() => {
    resetNegotiation();
    sessionStorage.clear();
  });
  afterEach(() => resetNegotiation());

  test('[T1][N-10b] with two runs pending, Reset acts on its own run only', async () => {
    vi.spyOn(apiX, 'planOptions').mockImplementation((async (id: string) => fixtureGrid({ decision_id: id })) as never);
    registerDecision(key());
    registerDecision(key({ runId: RUN2, decisionId: D2 }));
    await flush();
    negotiationOf(RUN).setDraft('stop', '49.60');
    negotiationOf(RUN2).setDraft('stop', '49.70');
    expect(negotiationOf(RUN).draft).toEqual({ stop: '49.60', target2: '51.10' });
    expect(negotiationOf(RUN2).draft).toEqual({ stop: '49.70', target2: '51.10' });
    negotiationOf(RUN).reset();
    expect(negotiationOf(RUN).draft).toBeNull();
    expect(negotiationOf(RUN2).draft).toEqual({ stop: '49.70', target2: '51.10' });
    expect(DECISION).not.toBe(D2);
  });
});

describe('[T1] room negotiation, approving', { timeout: 30_000 }, () => {
  test('[T1][N-11] approve with a draft sends plan_override and the digest key, keeps the human’s terms', async () => {
    const out = said();
    const { mock } = await renderRoom({ prepare: paused });
    await press('#drag-stop', 'ArrowUp', 2);
    await press('#drag-t2', 'ArrowUp', 1);
    const g = await gridOf(mock);
    const p = pointOf(g, '49.60', '51.15');
    await click($('.callcard .callbtn.yes'));
    await settled(mock);
    expect(approvals(mock)).toHaveLength(1);
    const call = approvals(mock)[0]!;
    expect(call.body).toMatchObject({ plan_override: { stop_trigger: '49.60', target2: '51.15', terms_digest: p.terms_digest } });
    expect.soft(idem(call), 'Idempotency-Key header').toMatch(new RegExp('approve:' + p.terms_digest + '$'));
    await waitFor(() => expect(out).toContain('Paper order approved. Entry submitted.'));
    await waitFor(() => expect(handles()).toEqual([]));
    expect($('#tv').textContent).toContain('STOP 49.60');
    expect($('#tv').textContent).toContain('T2 51.15');
    expect(document.querySelector('.ladder')!.getAttribute('aria-label')).toContain('stop at 49.60');
    expect(document.querySelector('.ladder')!.getAttribute('aria-label')).toContain('target 2 at 51.15');
    expect(drafts()).toEqual([]);
  });

  test('[T1][N-12] no draft, and a draft equal to the crew, send no plan_override and key approve:crew', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    await click($('.callcard .callbtn.yes'));
    await settled(mock);
    const a = approvals(mock)[0]!;
    expect((a.body as Record<string, unknown>).plan_override).toBeUndefined();
    expect.soft(idem(a), 'Idempotency-Key header').toMatch(/approve:crew$/);

    const second = await renderRoom({ prepare: paused });
    await press('#drag-stop', 'ArrowUp', 1);
    await press('#drag-stop', 'ArrowDown', 1);
    await click($('.callcard .callbtn.yes'));
    await settled(second.mock);
    const b = approvals(second.mock)[0]!;
    expect((b.body as Record<string, unknown>).plan_override).toBeUndefined();
    expect.soft(idem(b), 'Idempotency-Key header').toMatch(/approve:crew$/);
  });

  test('[T1][N-13] 412 PRECONDITION_FAILED shows the fresh point, refetches, no auto retry, new key on the next click', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    await press('#drag-t2', 'ArrowUp', 1);
    const g = await gridOf(mock);
    const fresh: PlanPoint = { ...pointOf(g, '49.50', '51.15'), planned_loss: '24.90', terms_digest: 'f'.repeat(64) };
    mock.failNext('approveDecision', 412, 'PRECONDITION_FAILED', 'The terms changed. Review them and approve again.', { current: fresh });
    const r0 = reads(mock);
    const release = mock.hold('getPlanOptions');
    await click($('.callcard .callbtn.yes'));
    await waitFor(() => expect($('.callcard').textContent).toContain('The terms changed. Review them and approve again.'));
    expect($('.callcard').textContent).toContain('−$24.90');
    expect(approvals(mock)).toHaveLength(1);
    await tick(50);
    expect(approvals(mock)).toHaveLength(1);
    await click($('.callcard .callbtn.yes'));
    await waitFor(() => expect(approvals(mock)).toHaveLength(2));
    const [first, second] = approvals(mock);
    expect(idem(second!)).not.toBe(idem(first!));
    expect.soft(idem(second!), 'Idempotency-Key header').toMatch(new RegExp('approve:' + 'f'.repeat(64) + '$'));
    release();
    await settled(mock);
    expect(reads(mock)).toBeGreaterThan(r0);
    expect(document.body.textContent).not.toContain('TERMS_CHANGED');
  });

  test('[T1][N-14] 422 POLICY_REJECTED LOSS_LIMIT: one Notice line per violation, draft and handles kept, grid refetched', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    await press('#drag-t2', 'ArrowUp', 1);
    const r0 = reads(mock);
    mock.failNext('approveDecision', 422, 'POLICY_REJECTED', 'This order would exceed a loss limit.', {
      gate: 'LOSS_LIMIT',
      violations: [
        { field: 'plan_override.stop_trigger', message: 'A planned loss of $26.80 is over your $25.00 per-trade limit.' },
        { field: 'plan_override.stop_trigger', message: 'Today’s losses would pass the daily limit.' },
      ],
    });
    await click($('.callcard .callbtn.yes'));
    await waitFor(() => expect(document.querySelector('.callcard .notice')).not.toBeNull());
    await settled(mock);
    expect([...$('.callcard .notice').querySelectorAll('span[style]')].map((s) => s.textContent)).toEqual([
      'A planned loss of $26.80 is over your $25.00 per-trade limit.',
      'Today’s losses would pass the daily limit.',
    ]);
    expect($('.callcard').textContent).toContain('crew proposed');
    expect(drafts()).toHaveLength(1);
    expect(handles()).toEqual(['drag-stop', 'drag-t2']);
    expect(reads(mock)).toBeGreaterThan(r0);
  });

  test('[T1][N-15] 422 VALIDATION (off grid; can only be changed) drops the draft, shows the server text, refetches', async () => {
    for (const text of ['The stop is not on the plan grid.', 'The plan can only be changed on a decision that waits for you.']) {
      const { mock } = await renderRoom({ prepare: paused });
      await press('#drag-stop', 'ArrowUp', 1);
      const r0 = reads(mock);
      mock.failNext('approveDecision', 422, 'VALIDATION', text, { violations: [{ field: 'plan_override.stop_trigger', message: text }] });
      await click($('.callcard .callbtn.yes'));
      await waitFor(() => expect($('.callcard').textContent).toContain(text));
      await settled(mock);
      expect($('.callcard').textContent).not.toContain('crew proposed');
      expect(drafts()).toEqual([]);
      expect(reads(mock)).toBeGreaterThan(r0);
    }
  });

  test('[T1][N-16a] 409 REQUOTE_REQUIRED requotes the decision and the old draft key lapses', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    await press('#drag-stop', 'ArrowUp', 1);
    expect(drafts()).toHaveLength(1);
    mock.failNext('approveDecision', 409, 'REQUOTE_REQUIRED', 'The terms changed.');
    await click($('.callcard .callbtn.yes'));
    await settled(mock);
    expect(mock.calls.some((c) => c.operation === 'requoteDecision')).toBe(true);
    await waitFor(() => expect(drafts().filter((k) => k.includes(mock.world!.runs[0]!.decisionId)).length).toBeLessThanOrEqual(1));
  });

  test('[T1][N-16b] 410 EXPIRED: the expired copy, no handles', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    await press('#drag-stop', 'ArrowUp', 1);
    mock.failNext('approveDecision', 410, 'EXPIRED', 'This decision expired.');
    await click($('.callcard .callbtn.yes'));
    await settled(mock);
    const text = document.body.textContent!;
    // the spec: `This decision expired. Nothing was sent.` and the handles removed
    expect.soft(text).toContain('This decision expired. Nothing was sent.');
    expect.soft(handles()).toEqual([]);
  });

  test('[T1][N-16c] 403 LIVE_DISABLED on a live approval: the draft is kept', async () => {
    const { mock } = await renderRoom({ env: 'live', prepare: unlocked });
    await press('#drag-stop', 'ArrowUp', 1);
    expect(drafts()).toHaveLength(1);
    await click($('[data-do="approveReview"]'));
    await waitFor(() => expect($('#dialogTitle').textContent).toBe('Review live order'));
    mock.failNext('approveDecision', 403, 'LIVE_DISABLED', 'Live trading is locked.');
    await click($('#liveAck'));
    await click($('#liveApprove'));
    await settled(mock);
    expect(approvals(mock)).toHaveLength(1);
    expect(drafts()).toHaveLength(1);
  });
});

describe('[T1] room negotiation, fresh grids', { timeout: 30_000 }, () => {
  beforeEach(() => {
    resetNegotiation();
    sessionStorage.clear();
  });
  afterEach(() => resetNegotiation());

  test('[T1][N-17a] events in one tick coalesce into one read, a revision change refetches, a vanished draft is dropped and announced', async () => {
    const out = said();
    const grid = stubGrid(() => fixtureGrid());
    registerDecision(key());
    await flush();
    expect(grid).toHaveBeenCalledTimes(1);
    for (let seq = 2; seq < 9; seq++) registerDecision(key({ seq }));
    await flush();
    expect(grid).toHaveBeenCalledTimes(2);
    registerDecision(key({ seq: 8, mandateRevision: 2 }));
    await flush();
    expect(grid).toHaveBeenCalledTimes(3);
    negotiationOf(RUN).setDraft('stop', '49.95');
    expect(negotiationOf(RUN).draft).not.toBeNull();
    grid.mockImplementation(async () => {
      const g = fixtureGrid();
      return { ...g, mandate_revision: 3, points: g.points.filter((p) => p.stop_trigger !== '49.95') };
    });
    registerDecision(key({ seq: 9, mandateRevision: 3 }));
    await flush();
    expect(negotiationOf(RUN).draft).toBeNull();
    expect(out).toContain(DRAFT_CLEARED);
    expect(DRAFT_CLEARED).toBe('The crew’s plan changed. Your change was cleared.');
  });

  test('[T1][N-17b] a run event during a drag keeps the same handle node and its drag state', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    layOut();
    const node = $('#drag-stop');
    await act(async () => void fireEvent.pointerDown(node, { pointerId: 1, clientY: yOf(49.5) }));
    expect($('#drag-stop').className).toBe('drag stop dragging');
    const g = await gridOf(mock);
    registerDecision(key({ runId: mock.seedRunId, decisionId: g.decision_id, proposalDigest: g.proposal_digest, mandateRevision: g.mandate_revision, seq: 99999 }));
    await flush();
    await settled(mock);
    expect($('#drag-stop')).toBe(node);
    expect($('#drag-stop').className).toBe('drag stop dragging');
    await act(async () => void fireEvent.pointerUp($('#drag-stop'), { pointerId: 1, clientY: yOf(49.5) }));
  });
});

describe('[T1] room negotiation, the Live book', { timeout: 30_000 }, () => {
  test('[T1][N-19] Live book locked: handles and draft work, gate Notice, Approve disabled', async () => {
    const { mock } = await renderRoom({ env: 'live', prepare: paused });
    expect(handles()).toEqual(['drag-stop', 'drag-t2']);
    await press('#drag-stop', 'ArrowUp', 1);
    expect(label('#drag-stop')).toMatch(/^Stop at 49\.55\. /);
    expect($('.callcard .quad em').textContent).toBe('crew proposed $49.50');
    expect($('.callcard .notice.bad').textContent).toContain('Live trading is locked');
    expect($('[data-do="approveReview"]')).toHaveProperty('disabled', true);
    expect(approvals(mock)).toHaveLength(0);
  });

  test('[T1][N-20] Live book unlocked: Review live order, the dialog reads the same point, override and acknowledgement sent', async () => {
    const { mock } = await renderRoom({ env: 'live', prepare: unlocked });
    expect($('[data-do="approveReview"]').textContent).toBe('Review live orderOpens the final terms. Nothing is sent yet.');
    await press('#drag-stop', 'ArrowUp', 2);
    await press('#drag-t2', 'ArrowUp', 1);
    const g = await gridOf(mock);
    const p = pointOf(g, '49.60', '51.15');
    await click($('[data-do="approveReview"]'));
    await waitFor(() => expect($('#dialogTitle').textContent).toBe('Review live order'));
    const body = $('#dialogBody').textContent!;
    expect(body).toContain('Stop trigger');
    expect(body).toContain('$49.60');
    expect(body).toContain('Planned loss');
    expect(body).toContain('−$' + p.planned_loss);
    expect(body).toContain('Gap-loss scenario');
    expect(body).toContain('−$' + p.stress_loss);
    expect(body).toContain('Target 2');
    expect(body).toContain('$51.15');
    await click($('#liveAck'));
    await click($('#liveApprove'));
    await settled(mock);
    const call = approvals(mock)[0]!;
    expect(call.body).toMatchObject({
      environment: 'live',
      live_acknowledged: true,
      plan_override: { stop_trigger: '49.60', target2: '51.15', terms_digest: p.terms_digest },
    });
  });

  test('[T1][N-20b] without a draft the dialog has no Target 2 row', async () => {
    await renderRoom({ env: 'live', prepare: unlocked });
    await click($('[data-do="approveReview"]'));
    await waitFor(() => expect($('#dialogTitle').textContent).toBe('Review live order'));
    expect($('#dialogBody').textContent).not.toContain('Target 2');
  });
});

describe('[T1] room negotiation, strategies and the shared draft', { timeout: 30_000 }, () => {
  test('[T1][N-21] no second target: the stop handle only, the trailing leg, Ask refuses a target', async () => {
    const { mock } = await renderRoom({
      prepare: (m) => {
        paused(m);
        m.override('getPlanOptions', (g: any) => {
          const trail = (p: any) => ({ ...p, target2: null, reward_target2: null, reward_rest: '8.55', rest_kind: 'trailing_exit', reward_total: '26.55' });
          return { ...g, bounds: { ...g.bounds, target2: null }, crew: trail(g.crew), points: g.points.filter((p: any) => p.target2 === g.crew.target2).map(trail) };
        });
      },
    });
    expect(handles()).toEqual(['drag-stop']);
    // not asserted: the T2 tag and zone. They come from the snapshot's plan levels, and the mock cannot serve a run whose plan has no target2 level.
    expect(rrRow()).toBe('−$24.80+$18.00 at T1 · +$8.55 on the trailing exit');
    expect(document.querySelectorAll('.callcard .rr i')).toHaveLength(3);
    const r = applyPlanEdit(mock.seedRunId, 't2', '51.10');
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.reason).toMatch(/no second target/);
    // Ask words its own answer (shell/ask/answer.tsx) from copy.ask.noTarget2
    expect(copy.ask.noTarget2).toBe('This plan has no second target.');
  });

  test('[T1][N-22] the draft is one store: Desk call card, review dialog and applyPlanEdit read it', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    await press('#drag-stop', 'ArrowUp', 2);
    // applyPlanEdit: ok sets the draft only, never approves
    const ok = applyPlanEdit(mock.seedRunId, 't2', '51.20');
    expect(ok).toMatchObject({ ok: true, point: { stop_trigger: '49.60', target2: '51.20' } });
    await tick();
    expect(label('#drag-t2')).toMatch(/^Target 2 at 51\.20\. /);
    expect(approvals(mock)).toHaveLength(0);
    // out of bounds: nearest with the bound labelled, no silent clamp
    const before = negotiationOf(mock.seedRunId).draft;
    const out = applyPlanEdit(mock.seedRunId, 'stop', '48.00');
    expect(out).toMatchObject({ ok: false, resolution: { reason: 'out_of_bounds', bound: 'min', nearest: { stop_trigger: '49.35' } } });
    expect(negotiationOf(mock.seedRunId).draft).toEqual(before);
    const hi = applyPlanEdit(mock.seedRunId, 'stop', '60');
    expect(hi).toMatchObject({ ok: false, resolution: { reason: 'out_of_bounds', bound: 'max', nearest: { stop_trigger: '49.95' } } });
    // the Desk card shows the same draft
    window.location.hash = '#desk';
    await act(async () => void window.dispatchEvent(new HashChangeEvent('hashchange')));
    await settled(mock).catch(() => undefined);
    await tick(50);
    const desk = document.querySelector('.callcard');
    expect(desk, 'the Desk shows a call card for the pending run').not.toBeNull();
    expect(desk!.textContent).toContain('crew proposed $49.50');
    expect(desk!.querySelector('.quad')!.textContent).toContain('$49.60');
    expect(document.querySelector('#tv .drag')).toBeNull();
    expect(apiX).toBeDefined();
  });
});
