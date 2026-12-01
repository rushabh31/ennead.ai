// @vitest-environment jsdom
/**
 * One call card implementation for the Room and the Desk (`useCallCard`), and the live review dialog reading the same
 * draft. Live here is the mock world's: Alpaca live has never been exercised against the real service.
 */
import { act, fireEvent, waitFor } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import type { Mock } from '../../mocks';
import { $, click, renderRoom, tick } from './helpers';

const paused = (m: Mock) => m.world!.runs.forEach((r) => (r.paused = true));
/** the live book's terms without the lock (the gate is the server's; T1 still checks every live gate) */
const unlocked = (m: Mock) => {
  paused(m);
  m.override('getRunSnapshot', (s: any) => (s.decision ? { ...s, decision: { ...s.decision, gate_message: null } } : s));
  const open = (p: any) => {
    const issues = p.issues.filter((i: any) => i.code !== 'GATE');
    return { ...p, issues, blocking: issues.some((i: any) => i.blocking) };
  };
  m.override('getPlanOptions', (g: any) => ({ ...g, crew: open(g.crew), points: g.points.map(open) }));
};
/** no request in flight (the Desk has no #roomLive for the Room's `settled`) */
const settled = (m: Mock) =>
  waitFor(
    async () => {
      await act(() => new Promise((done) => setTimeout(done, 5)));
      expect(m.pending()).toBe(0);
    },
    { timeout: 5000 },
  );
const quad = (root: ParentNode) => [...root.querySelectorAll('.callcard .quad > div')].map((d) => d.textContent);

describe('useCallCard: the Room and the Desk', { timeout: 20_000 }, () => {
  test('the Desk card shows the Room draft, without handles', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    await act(async () => void fireEvent.keyDown($('#drag-t2'), { key: 'ArrowUp' }));
    const room = quad(document);
    const rr = $('.callcard .rr + .row').textContent;
    expect($('.callcard').textContent).toContain('You changed the crew’s plan.');
    await act(async () => {
      location.hash = '#desk';
      window.dispatchEvent(new HashChangeEvent('hashchange'));
    });
    await settled(mock);
    await waitFor(() => expect(document.querySelector('.callcard')).not.toBeNull());
    expect(document.querySelector('.drag')).toBeNull();
    expect(quad(document)).toEqual(room);
    expect($('.callcard .rr + .row').textContent).toBe(rr);
    expect($('.callcard').textContent).toContain('You changed the crew’s plan.');
  });

  test('a paper approve from the Desk refetches the run list, summary and orders', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    await act(async () => {
      location.hash = '#desk';
      window.dispatchEvent(new HashChangeEvent('hashchange'));
    });
    await settled(mock);
    await waitFor(() => expect(document.querySelector('.callcard .callbtn.yes')).not.toBeNull());
    const from = mock.calls.length;
    await click($('.callcard .callbtn.yes'));
    await settled(mock);
    const after = mock.calls.slice(from).map((c) => c.operation);
    expect(after).toContain('approveDecision');
    expect(after).toEqual(expect.arrayContaining(['listRuns', 'listOrders']));
  });
});

describe('the live review dialog', { timeout: 20_000 }, () => {
  // deviation: room-live-review-target2
  test('shows the selected point, the Target 2 row for a draft, and sends the override with the acknowledgement', async () => {
    const { mock } = await renderRoom({ env: 'live', prepare: unlocked });
    await act(async () => void fireEvent.keyDown($('#drag-t2'), { key: 'ArrowUp' }));
    await act(async () => void fireEvent.keyDown($('#drag-stop'), { key: 'ArrowUp' }));
    await click($('.callcard .callbtn.yes'));
    await settled(mock);
    const dialog = await waitFor(() => $('dialog[open], [role="dialog"]'));
    const text = dialog.textContent ?? '';
    expect(text).toContain('Target 2$51.15');
    expect(text).toContain('Stop trigger$49.55');
    await act(async () => void fireEvent.click($('#liveAck')));
    await tick();
    await click($('#liveApprove'));
    await settled(mock);
    const call = mock.calls.find((c) => c.operation === 'approveDecision');
    expect(call).toBeDefined();
    const body = call!.body as { live_acknowledged: boolean; plan_override?: { stop_trigger: string; target2: string } };
    expect(body.live_acknowledged).toBe(true);
    expect(body.plan_override).toMatchObject({ stop_trigger: '49.55', target2: '51.15' });
  });

  test('a Desk approve in the live book opens the same dialog', async () => {
    const { mock } = await renderRoom({ env: 'live', prepare: unlocked });
    await act(async () => {
      location.hash = '#desk';
      window.dispatchEvent(new HashChangeEvent('hashchange'));
    });
    await settled(mock);
    await waitFor(() => expect(document.querySelector('.callcard .callbtn.yes')).not.toBeNull());
    expect($('.callcard .callbtn.yes').dataset.do).toBe('approveReview');
    await click($('.callcard .callbtn.yes'));
    await settled(mock);
    await waitFor(() => expect(document.querySelector('#liveApprove')).not.toBeNull());
  });
});
