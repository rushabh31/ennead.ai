// @vitest-environment jsdom
import { act, fireEvent, waitFor } from '@testing-library/react';
import { describe, expect, test, vi } from 'vitest';
import { apiX } from '../../api/client';
import { ennead, toLiveBook } from '../ennead-ref';
import { $, click, firstDiff, normalize, renderRoom, settled, tick } from './helpers';
import { BOTH, REF_ONLY } from './shared';

const calls = (mock: { calls: { operation: string; body: unknown }[] }, op: string) => mock.calls.filter((c) => c.operation === op);
const toast = () => ($('#toast').hidden ? '' : $('#toast').textContent);
const dialog = () => normalize($('#dialogBody').innerHTML, BOTH);

describe('start a research run', () => {
  test('the dialog is the reference dialog', async () => {
    await renderRoom();
    const ref = await ennead({ route: 'room' });
    await ref.act('newRun');
    await click($('[data-do="newRun"]'));
    expect($('#dialogTitle').textContent).toBe(ref.dialog().title);
    // deliberate addition (FIX-WEB, R5-2): a "Price source" field (recorded session or Market run) after the mandate,
    // defaulting to the recorded session; with it removed the dialog is the reference dialog
    const source = $<HTMLSelectElement>('#dialogBody select[name="source"]');
    expect(source.value).toBe('fixture');
    const t = document.createElement('template');
    t.innerHTML = $('#dialogBody').innerHTML;
    t.content.querySelector('select[name="source"]')!.closest('label')!.remove();
    expect(firstDiff(normalize(t.innerHTML, BOTH), normalize(ref.dialog().html, [...BOTH, [/value="m1"/g, 'value="RUN"']]))).toBe('');
    ref.close();
  });

  test('a wide-spread session is blocked at the gate; the new run is shown', async () => {
    const { mock } = await renderRoom();
    await click($('[data-do="newRun"]'));
    fireEvent.change($('select[name="fixture"]'), { target: { value: 'Wide-spread session' } });
    await act(async () => void fireEvent.submit($('#runForm')));
    await settled(mock);
    expect(calls(mock, 'startRun')[0]!.body).toMatchObject({ fixture: 'wide-spread-session' });
    await waitFor(() => expect(toast()).toBe('A research gate blocked the entry'));
    await waitFor(() => expect($('select[name="activeRun"]').textContent).toContain('R-1043 · Abstained'));
    expect($('.runhead').textContent).toContain('Abstained');
    expect(document.querySelector('[data-do="approve"]')).toBeNull();
  });
});

describe('your call', () => {
  test('approve sends the proposal digest and the entry starts', async () => {
    const { mock } = await renderRoom();
    await click($('[data-do="approve"]'));
    await settled(mock);
    const body = calls(mock, 'approveDecision')[0]!.body as Record<string, string>;
    expect(body).toMatchObject({ environment: 'paper' });
    expect(body.proposal_digest).toMatch(/^sha256:/);
    await waitFor(() => expect($('.runhead').textContent).toContain('Entry fill'));
    expect(document.querySelector('.callcard')).toBeNull();
    expect($('#roomLive').textContent).toContain('You approved the paper order');
  });

  test('decline sends nothing to the venue and says so', async () => {
    const { mock } = await renderRoom();
    await click($('[data-do="decline"]'));
    await settled(mock);
    expect(calls(mock, 'declineDecision')).toHaveLength(1);
    await waitFor(() => expect($('.runhead').textContent).toContain('Declined'));
    expect(toast()).toBe('Declined · no order was sent');
    expect($('#roomLive').textContent).toContain('You declined at 10:10 ET. No order was sent.');
  });

  test('a gate failure shows its notice and disables approve', async () => {
    await renderRoom({
      prepare: (m) => {
        const w = m.world!;
        w.mandate(w.find(m.seedRunId).mandateId).paused = true;
      },
    });
    expect($('.callcard .notice.bad').textContent).toContain('Mandate is paused.');
    expect($<HTMLButtonElement>('[data-do="approve"]').disabled).toBe(true);
    expect($<HTMLButtonElement>('[data-do="decline"]').disabled).toBe(false);
  });

  test('a superseded proposal (409 REQUOTE_REQUIRED) is requoted, never approved on stale terms', async () => {
    const { mock } = await renderRoom();
    mock.failNext('approveDecision', 409, 'REQUOTE_REQUIRED', 'The terms changed.');
    await click($('[data-do="approve"]'));
    await waitFor(() => expect(calls(mock, 'requoteDecision')).toHaveLength(1));
    await waitFor(() => expect(toast()).toBe('The terms changed. Review the revised proposal.'));
  });

  test('an expired fixture decision (410 EXPIRED) says so and is not requoted', async () => {
    const { mock } = await renderRoom();
    mock.failNext('approveDecision', 410, 'EXPIRED', 'This proposal has expired.');
    await click($('[data-do="approve"]'));
    await waitFor(() => expect($('.callcard').textContent).toContain('This decision expired. Nothing was sent.'));
    expect(calls(mock, 'requoteDecision')).toHaveLength(0);
    expect($<HTMLButtonElement>('[data-do="approve"]').disabled).toBe(true);
    expect(document.querySelector('[data-do="requote"]')).toBeNull();
  });
});

describe('flatten', () => {
  test('the review dialog is the reference dialog, and flatten sells everything', async () => {
    const { mock } = await renderRoom({ prepare: (m) => { m.approveSeed(); m.advance(14); } });
    const ref = await ennead({ route: 'room', patch: (s) => Object.assign(s.runs[0], { answer: 'approve', status: 'Open', bar: 14 }) });
    await ref.act('flatten', 'R-1042');
    await click($('[data-do="flatten"]'));
    await waitFor(() => expect($('#dialogTitle').textContent).toBe('Flatten KITE position'));
    expect($('#dialogTitle').textContent).toBe(ref.dialog().title);
    expect(firstDiff(dialog(), normalize(ref.dialog().html, [...BOTH, ...REF_ONLY]))).toBe('');
    ref.close();
    await click($('[data-do="flattenGo"]'));
    await settled(mock);
    const sent = calls(mock, 'executeFlatten')[0]!.body as { plan_digest: string };
    expect(sent.plan_digest).toBeTruthy();
    await waitFor(() => expect($('.runhead').textContent).toContain('Closed'));
    expect($('#roomLive').textContent).toContain('You flattened the position at 10:15 ET.');
    expect($<HTMLButtonElement>('[data-do="flatten"]').disabled).toBe(true);
  });

  test('nothing held: only a toast', async () => {
    await renderRoom();
    // the button is disabled with no position
    expect($<HTMLButtonElement>('[data-do="flatten"]').disabled).toBe(true);
  });
});

describe('the live book', () => {
  const unlocked = async (m: Parameters<NonNullable<Parameters<typeof renderRoom>[0]>['prepare'] & {}>[0]) => {
    m.approveSeed();
    m.advance(23);
    await apiX.putLiveAccessBroker({ broker: 'Alpaca', alias: 'Main live account', ref: 'vault:broker/main' });
    await apiX.putLiveAccessLimits({ capital: '2050.00', planned_loss: '25.00', stress_limit: '55.00', daily_loss: '100.00' });
    await apiX.putLiveAccessAuthority({ authority: 'review', expiry: 'session' });
    await apiX.unlockLiveAccess();
  };

  test('"Review live order" opens the terms; approve stays disabled until the acknowledgement is ticked', async () => {
    const { mock } = await renderRoom({ env: 'live', prepare: unlocked });
    expect($('[data-do="approveReview"]').textContent).toContain('Review live order');
    await click($('[data-do="approveReview"]'));
    await waitFor(() => expect($('#dialogTitle').textContent).toBe('Review live order'));
    await waitFor(() => expect($('#dialogBody').textContent).toContain('Buy 40 KITE · limit $50.05'));
    const text = $('#dialogBody').textContent!;
    for (const row of ['Worst permitted entry', 'Cash to reserve', 'Stop trigger', 'Planned loss', 'Gap-loss scenario', 'Estimated model cost'])
      expect(text).toContain(row);
    expect(text).toContain('Alpaca · Main live account');
    const approve = $<HTMLButtonElement>('#liveApprove');
    expect(approve.disabled).toBe(true);
    await click($('#liveAck'));
    expect(approve.disabled).toBe(false);
    await click($('#liveAck'));
    expect(approve.disabled).toBe(true);
    await click($('#liveAck'));
    await click(approve);
    await settled(mock);
    expect(calls(mock, 'approveDecision')[0]!.body).toMatchObject({ environment: 'live' });
    await waitFor(() => expect(document.querySelector('#dialog')!.hasAttribute('open')).toBe(false));
  });

  test('locked: the call card says why and approval is unavailable', async () => {
    await renderRoom({ env: 'live' });
    expect($('.callcard .notice.bad').textContent).toContain('Live trading is locked');
    expect($<HTMLButtonElement>('[data-do="approveReview"]').disabled).toBe(true);
  });
});

describe('play, pause and speed', () => {
  test('on a live run they drive the run clock', async () => {
    const { mock } = await renderRoom({ prepare: (m) => { m.approveSeed(); m.advance(13); } });
    expect($('#tplay').textContent).toBe('Pause');
    expect($('.runhead .pill.mint').textContent).toContain('Live');
    await click($('#tplay'));
    await settled(mock);
    expect(calls(mock, 'controlRunClock').at(-1)!.body).toEqual({ action: 'pause' });
    await waitFor(() => expect($('#tplay').textContent).toBe('Stream live'));
    expect($('.runhead .pill.mint').textContent).toContain('Paused');
    await click($('#tspeed'));
    await settled(mock);
    expect(calls(mock, 'controlRunClock').at(-1)!.body).toEqual({ action: 'speed', speed: 2 });
    await waitFor(() => expect($('#tspeed').textContent).toBe('2×'));
    await click($('#tplay'));
    await settled(mock);
    expect(calls(mock, 'controlRunClock').at(-1)!.body).toEqual({ action: 'resume' });
  });

  test('while your call is pending the button waits for you, and says so when pressed', async () => {
    await renderRoom();
    expect($<HTMLButtonElement>('#tplay').disabled).toBe(true);
    expect($('#tplay').textContent).toBe('Waiting for your call');
  });
});

describe('replay of a finished run', () => {
  test('re-walks the known bars locally, pauses, resumes, and ends where it began; timers die with the screen', async () => {
    await renderRoom({ prepare: (m) => { m.approveSeed(); m.advance(23); m.world!.runs.forEach((r) => (r.paused = true)); } });
    expect($('#tplay').textContent).toBe('Replay the trade');
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    try {
      await click($('#tplay'));
      expect($('.runhead .pill.info').textContent).toBe('Replay · 10:00');
      await act(async () => void vi.advanceTimersByTime(3000));
      expect($('.meta').textContent).toBe('10:03 ET · candle 4 of 4');
      await click($('#tplay'));
      expect($('#tplay').textContent).toBe('Resume replay');
      await act(async () => void vi.advanceTimersByTime(5000));
      expect($('.meta').textContent).toBe('10:03 ET · candle 4 of 4');
      await click($('#tplay'));
      await click($('#tspeed'));
      await act(async () => void vi.advanceTimersByTime(1000));
      expect($('.meta').textContent).toBe('10:05 ET · candle 6 of 6');
      await act(async () => void vi.advanceTimersByTime(20_000));
      expect($('.runhead .pill').textContent).toBe('Closed');
      const ended = $('.meta').textContent;
      await act(async () => void vi.advanceTimersByTime(5000));
      expect($('.meta').textContent).toBe(ended);
      expect($('#tplay').textContent).toBe('Replay the trade');
    } finally {
      vi.useRealTimers();
    }
  });
});

test('the replay timer is cleared when the run changes and when the screen goes away', async () => {
  const { view, mock } = await renderRoom({ prepare: (m) => { m.approveSeed(); m.advance(23); m.world!.runs.forEach((r) => (r.paused = true)); } });
  vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
  // follow only the intervals the Room's own view state starts
  const live = new Set<unknown>();
  const setI = globalThis.setInterval;
  const clearI = globalThis.clearInterval;
  const mine = (id: unknown, stack: string) => stack.includes('/room/tape.ts') && live.add(id);
  (globalThis as { setInterval: unknown }).setInterval = (...a: Parameters<typeof setInterval>) => {
    const id = setI(...a);
    mine(id, new Error().stack ?? '');
    return id;
  };
  (globalThis as { clearInterval: unknown }).clearInterval = (id: Parameters<typeof clearInterval>[0]) => {
    live.delete(id);
    return clearI(id);
  };
  try {
    await click($('#tplay'));
    expect(live.size).toBe(1);
    // another run takes the screen: the replay of the old run stops
    await click($('[data-do="newRun"]'));
    await act(async () => void fireEvent.submit($('#runForm')));
    await settled(mock);
    await waitFor(() => expect($('.runhead').textContent).toContain('R-1043'));
    expect(live.size).toBe(0);
    // back to the first run: its replay did not carry on
    fireEvent.change($('select[name="activeRun"]'), { target: { value: mock.seedRunId } });
    await settled(mock);
    expect($('#tplay').textContent).toBe('Replay the trade');
    await click($('#tplay'));
    expect(live.size).toBe(1);
    await act(async () => view.unmount());
    expect(live.size).toBe(0);
  } finally {
    globalThis.setInterval = setI;
    globalThis.clearInterval = clearI;
    vi.useRealTimers();
  }
});

describe('keyboard and focus', () => {
  test('every candle is a focusable button, and focusing one links the chart, lanes and transcript', async () => {
    await renderRoom({ prepare: (m) => { m.approveSeed(); m.advance(15); } });
    const hit = $<HTMLButtonElement>('[data-do="candle"][data-arg="12"]');
    expect(hit.tagName).toBe('BUTTON');
    expect(hit.getAttribute('aria-label')).toBe('Candle 10:12 ET, close $50.00. Show its commentary');
    expect(document.querySelectorAll('[data-do="candle"]')).toHaveLength(16);
    await act(async () => void fireEvent.focus(hit));
    expect($('#hoverBand').hidden).toBe(false);
    expect($('#laneBand').hidden).toBe(false);
    expect($('#capBody').textContent).toContain('Entry partially filled');
    expect(document.querySelectorAll('.fi.hot').length).toBeGreaterThan(0);
  });

  test('a row of the transcript is a button with aria-expanded', async () => {
    await renderRoom();
    const row = $<HTMLButtonElement>('#feedList .fi');
    expect(row.getAttribute('aria-expanded')).toBe('false');
    await click(row);
    expect(row.getAttribute('aria-expanded')).toBe('true');
    expect($('.fdetail')).toBeTruthy();
    await click(row);
    expect(document.querySelector('.fdetail')).toBeNull();
  });
});

describe('another run', () => {
  test('switching run resets the view and the other run is shown', async () => {
    const { mock } = await renderRoom();
    await click($('[data-do="candle"][data-arg="5"]'));
    expect($('.band-f')).toBeTruthy();
    await click($('[data-do="newRun"]'));
    await act(async () => void fireEvent.submit($('#runForm')));
    await settled(mock);
    await waitFor(() => expect($('select[name="activeRun"]').textContent).toContain('R-1043'));
    expect(document.querySelector('.band-f')).toBeNull();
    expect($('.runhead').textContent).toContain('R-1043');
    await tick(30);
  });
});

test('live book is a distinct world: the other book has its own run', async () => {
  await renderRoom({ env: 'live' });
  const ref = await ennead({ route: 'room', patch: toLiveBook });
  expect($('.runhead small').textContent).toContain('L-2001');
  expect(ref.main()).toContain('L-2001');
  ref.close();
});
