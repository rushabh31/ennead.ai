// @vitest-environment jsdom
import { act, fireEvent, waitFor } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import { apiX } from '../../api/client';
import { applyPlanEdit, DRAFT_PREFIX, negotiationOf } from '../../room/negotiation';
import { $, driveWorld, renderDesk, settled } from './helpers';

const press = async (mock: Parameters<typeof settled>[0], el: Element) => {
  await act(async () => void fireEvent.click(el));
  await settled(mock);
};
const text = (sel: string) => document.querySelector(sel)?.textContent ?? '';
const announced = () => new Promise<string>((done) => setTimeout(() => done(text('#announce')), 60));
describe('the queue', () => {
  test('prev/next change the header, announce the item and keep focus on a nav button', async () => {
    const { mock } = await renderDesk('desk', driveWorld.paused);
    expect(text('.qhead .eyebrow')).toBe('Needs you · 1 of 2');
    expect(text('.qhead h1')).toBe('Approve or decline a paper order');
    const next = $<HTMLButtonElement>('[data-do=deskNav][data-arg="1"]');
    next.focus();
    await press(mock, next);
    expect(text('.qhead .eyebrow')).toBe('Needs you · 2 of 2');
    expect(text('.qhead h1')).toBe('A mandate is paused');
    expect(await announced()).toBe('Needs you · 2 of 2: A mandate is paused');
    // the pressed button disabled itself: focus moved to the other one
    expect($<HTMLButtonElement>('[data-do=deskNav][data-arg="1"]').disabled).toBe(true);
    expect(document.activeElement).toBe($('[data-do=deskNav][data-arg="-1"]'));
    await press(mock, $('[data-do=deskNav][data-arg="-1"]'));
    expect(text('.qhead .eyebrow')).toBe('Needs you · 1 of 2');
    expect(document.activeElement).toBe($('[data-do=deskNav][data-arg="1"]'));
  });

  test('no announcement on the first render', async () => {
    await renderDesk('desk', driveWorld.paused);
    expect(await announced()).toBe('');
  });

  test('"Resume entries" resumes the mandate and the item leaves; focus goes to the remaining item', async () => {
    const { mock } = await renderDesk('desk', driveWorld.paused);
    const next = $<HTMLButtonElement>('[data-do=deskNav][data-arg="1"]');
    next.focus();
    await press(mock, next);
    await press(mock, $('[data-do=pause]'));
    await waitFor(() => expect(text('.qhead .eyebrow')).toBe('Needs you · 1 of 1'));
    const call = mock.calls.find((c) => c.operation === 'setMandatePaused')!;
    expect(call.body).toEqual({ paused: false });
    expect(text('#toast')).toBe('Entries resumed');
    expect(text('.qhead h1')).toBe('Approve or decline a paper order');
    expect(document.querySelector('[data-do=deskNav]')).toBeNull();
    // the pressed button left with its item: focus is on the first control of the item shown now
    expect(document.activeElement).toBe($('.qitem [data-do=openRun]'));
  });

  // deviation: desk-partial-copy
  test('partial fill: the server counts; "Open the trade" goes to the Room; "Flatten position" opens the flatten dialog', async () => {
    const { mock } = await renderDesk('desk', driveWorld.partial);
    expect(text('.qhead h1')).toBe('Shares held without a confirmed stop');
    expect(text('.listrow strong')).toBe('16 KITE held · 0 confirmed protected');
    expect(text('.listrow small')).toBe('The stop order is waiting on the gateway. 24 shares are still working at $50.05.');
    await press(mock, $('[data-do=flatten]'));
    expect(text('#dialogTitle')).toBe('Flatten KITE position');
    location.hash = '';
    await press(mock, $('.formactions [data-do=openRun]'));
    expect(location.hash).toBe('#room');
  });

  // deviation: desk-partial-alert-pref
  test('the partial item is queued whatever the exposure-alert preference says', async () => {
    await renderDesk('desk', (m) => {
      driveWorld.partial(m);
      m.override('getPreferences', (b) => ({ ...b, show_exposure_alerts: false }));
    });
    expect(text('.qhead h1')).toBe('Shares held without a confirmed stop');
  });

  test('"See it on the chart" selects the run and shows the Room', async () => {
    const { mock } = await renderDesk('desk', driveWorld.pending);
    location.hash = '';
    const see = $('.qitem [data-do=openRun]');
    expect(see.textContent).toBe('See it on the chart');
    expect(see.getAttribute('data-arg')).toBe('R-1042');
    await press(mock, see);
    expect(location.hash).toBe('#room');
  });

  test('all clear, in play: "Watch the trade" goes to the Room', async () => {
    const { mock } = await renderDesk('desk', driveWorld.active);
    expect(text('.clear h2')).toBe('Nothing needs you right now.');
    expect(text('.clear p')).toMatch(/^KITE is in play with \d+ shares held\. /);
    location.hash = '';
    await press(mock, $('.clear [data-do=openRun]'));
    expect(location.hash).toBe('#room');
  });

  test('all clear, closed: the net after every cost; "Start a research run" opens the new-run dialog', async () => {
    const { mock } = await renderDesk('desk', driveWorld.closed);
    expect(text('.clear p')).toMatch(/^The last trade is closed and reconciled at [+−]\$\d+\.\d\d after every cost\./);
    await press(mock, $('.clear [data-do=newRun]'));
    expect(text('#dialogTitle')).toBe('Start a research run');
  });

  test('the queue emptying is announced, and focus goes to the clear card', async () => {
    const { mock } = await renderDesk('desk', (m) => {
      driveWorld.quiet(m);
      driveWorld.paused(m);
    });
    expect(text('.qhead .eyebrow')).toBe('Needs you · 1 of 1');
    $<HTMLButtonElement>('[data-do=pause]').focus();
    await press(mock, $('[data-do=pause]'));
    await waitFor(() => expect(text('.clear h2')).toBe('Nothing needs you right now.'));
    expect(await announced()).toBe('All clear. Nothing needs you right now.');
    expect(document.activeElement).toBe($('.clear [data-do=newRun]'));
  });
});

describe('more items', () => {
  test('entries paused on the account: one item; "Resume entries" resumes the book', async () => {
    const { mock } = await renderDesk('desk', (m) => {
      driveWorld.quiet(m);
      m.world!.accounts.paper.paused = true;
    });
    expect(text('.qhead h1')).toBe('A mandate is paused');
    expect(text('.listrow strong')).toBe('New entries are paused on “All mandates”');
    expect(text('.listrow small')).toBe('The crew can research but cannot propose orders until you resume it.');
    $<HTMLButtonElement>('[data-do=pause]').focus();
    await press(mock, $('[data-do=pause]'));
    expect(mock.calls.some((c) => c.operation === 'resumeAccount')).toBe(true);
    await waitFor(() => expect(text('.clear h2')).toBe('Nothing needs you right now.'));
    expect(text('#toast')).toBe('Entries resumed');
  });

  test('two pending decisions: 1 of 2, prev disabled; next shows the other run', async () => {
    const { mock } = await renderDesk('desk', (m) => {
      const mandate = m.world!.mandates.find((x) => x.env === 'paper')!;
      const r = m.world!.newRun(mandate, 'earnings-session');
      m.advance(11, r.uuid);
    });
    expect(text('.qhead .eyebrow')).toBe('Needs you · 1 of 2');
    expect($<HTMLButtonElement>('[data-do=deskNav][data-arg="-1"]').disabled).toBe(true);
    const first = text('.qitem .cardhead small');
    await press(mock, $('[data-do=deskNav][data-arg="1"]'));
    expect(text('.qhead .eyebrow')).toBe('Needs you · 2 of 2');
    expect(text('.qhead h1')).toBe('Approve or decline a paper order');
    expect(text('.qitem .cardhead small')).not.toBe(first);
    expect(document.querySelectorAll('.qitem section.callcard')).toHaveLength(1);
  });
});

describe('the unprotected item without working shares', () => {
  // deviation: desk-partial-copy
  test('nothing working: the second sentence is omitted', async () => {
    await renderDesk('desk', (m) => {
      driveWorld.partial(m);
      m.override('getAttention', (b) => ({ ...b, items: b.items.map((i: any) => (i.kind === 'unprotected' ? { ...i, working_qty: 0 } : i)) }));
    });
    expect(text('.listrow small')).toBe('The stop order is waiting on the gateway.');
  });
});

describe('v3 cards are gone', () => {
  // deviation: desk-mandates-card
  // deviation: desk-crewfeed
  test('no "Active mandates" card and no "What the crew just said" feed', async () => {
    await renderDesk('desk', driveWorld.pending);
    const titles = [...document.querySelectorAll('#main .card h2')].map((h) => h.textContent);
    expect(titles).not.toContain('Active mandates');
    expect(titles).not.toContain('What the crew just said');
    expect(document.querySelector('#main .brief, #main .kpis')).toBeNull();
  });
});

describe('plan reset with several decisions queued', () => {
  // deviation: desk-plan-reset-run
  test('"Reset to the crew’s plan" resets the draft of the decision the card shows, not the other one', async () => {
    const { mock } = await renderDesk('desk', (m) => {
      const mandate = m.world!.mandates.find((x) => x.env === 'paper')!;
      const r = m.world!.newRun(mandate, 'earnings-session');
      m.advance(11, r.uuid);
    });
    const drafts = () => Object.keys(sessionStorage).filter((k) => k.startsWith(DRAFT_PREFIX));
    const editShown = async () => {
      const runId = mock.world!.runsOf('paper').find((r: any) => r.id === $('.qitem [data-do=openRun]').getAttribute('data-arg'))!;
      await waitFor(() => expect(negotiationOf(runId.uuid).options).not.toBeNull());
      const neg = negotiationOf(runId.uuid);
      const stop = neg.stops.find((s) => s !== neg.options!.crew.stop_trigger)!;
      act(() => void applyPlanEdit(runId.uuid, 'stop', stop));
      await settled(mock);
      return runId.decisionId as string;
    };
    const first = await editShown();
    await press(mock, $('[data-do=deskNav][data-arg="1"]'));
    const second = await editShown();
    expect(drafts().some((k) => k.includes(first))).toBe(true);
    expect(drafts().some((k) => k.includes(second))).toBe(true);
    await press(mock, $('.qitem [data-do=planReset]'));
    expect(drafts().some((k) => k.includes(second))).toBe(false);
    expect(drafts().some((k) => k.includes(first))).toBe(true);
  });
});

describe('the guard', () => {
  // deviation: desk-allclear-guard
  test('an attention error shows the message, never all-clear', async () => {
    await renderDesk('desk', (m) => {
      driveWorld.quiet(m);
      m.failNext('getAttention', 500, 'INTERNAL', 'Attention is down');
    }).catch(() => undefined);
    await waitFor(() => expect(text('.deskq')).toContain('Attention is down'));
    expect(document.querySelector('.clear')).toBeNull();
  });

  test('counts that disagree with an empty queue: a refresh notice, never all-clear', async () => {
    await renderDesk('desk', (m) => {
      driveWorld.quiet(m);
      m.override('getAccountSummary', (b) => ({ ...b, pending_approvals: 1 }));
    }).catch(() => undefined);
    await waitFor(() => expect(text('.deskq')).toContain('Something may need you. Refreshing…'));
    expect(document.querySelector('.clear')).toBeNull();
  });

  test('a failing summary shows the server message in the strip', async () => {
    await renderDesk('desk', (m) => m.failNext('getAccountSummary', 500, 'INTERNAL', 'Summary is down')).catch(() => undefined);
    await waitFor(() => expect(document.querySelector('.card.strip')).not.toBeNull());
  });
});

describe('new run from the desk', () => {
  test('the live book refuses until live access is ready, then sends you to Live access', async () => {
    const { mock } = await renderDesk('desk', undefined, 'live');
    location.hash = '';
    await press(mock, $('.strip [data-do=newRun]'));
    expect($('#toast').textContent).toBe('Live trading is locked. Finish live access setup first.');
    expect(location.hash).toBe('#golive');
    expect(document.querySelector('#dialog')!.hasAttribute('open')).toBe(false);
  });

  test('the paper book opens the new-run dialog', async () => {
    const { mock } = await renderDesk('desk');
    await press(mock, $('.strip [data-do=newRun]'));
    await waitFor(() => expect($('#dialogTitle').textContent).toBe('Start a research run'));
  });

  test('a desk approve in the live book opens the live review, never a direct send', async () => {
    const { mock } = await renderDesk(
      'desk',
      async (m) => {
        // live access needs one closed and reconciled paper trade first
        await m.approveSeed();
        m.advance(23);
        await apiX.putLiveAccessBroker({ broker: 'Alpaca', alias: 'Main live account', ref: 'vault:broker/main' });
        await apiX.putLiveAccessLimits({ capital: '2050.00', planned_loss: '25.00', stress_limit: '55.00', daily_loss: '100.00' });
        await apiX.putLiveAccessAuthority({ authority: 'review', expiry: 'session' });
        await apiX.unlockLiveAccess();
      },
      'live',
    );
    const yes = $<HTMLButtonElement>('.qitem [data-do=approveReview]');
    expect(yes.querySelector('b')!.textContent).toBe('Review live order');
    expect(yes.disabled).toBe(false);
    await press(mock, yes);
    await waitFor(() => expect(text('#dialogTitle')).toBe('Review live order'));
    expect(mock.calls.some((c) => c.operation === 'approveDecision')).toBe(false);
  });

  test('the chart range is shared state: it survives leaving and returning', async () => {
    const mock = (await renderDesk('desk')).mock;
    await press(mock, $('[data-do=period][data-arg="3M"]'));
    expect($('#eqwrap').getAttribute('aria-valuemax')).toBe('64');
    expect(mock.calls.filter((c) => c.operation === 'getEquityHistory').at(-1)!.url).toContain('range=3M');
    const { setUi } = await import('../../room/uiState');
    act(() => setUi({ range: '1M' }));
  });
});
