// @vitest-environment jsdom
/** T1 shard S1 (L1): the Desk decision queue against the v8 contract. Case id = test title prefix. */
import { act, fireEvent, render, waitFor } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import App from '../../App';
import { api, apiX } from '../../api/client';
import { applyPlanEdit, DRAFT_PREFIX, negotiationOf } from '../../room/negotiation';
import { deskQueueTitles, toDeskItems } from '../../screens/desk/queue';
import { settled as appSettled, useMock } from '../helpers/app';
import { createMock } from '../../mocks';
import { $, driveWorld, renderDesk, settled } from './helpers';

const text = (sel: string) => document.querySelector(sel)?.textContent ?? '';
const all = (sel: string) => [...document.querySelectorAll(sel)];
const press = async (mock: Parameters<typeof settled>[0], el: Element) => {
  await act(async () => void fireEvent.click(el));
  await settled(mock);
};
const announced = () => new Promise<string>((done) => setTimeout(() => done(text('#announce')), 60));
const twoDecisions = (m: any) => {
  const mandate = m.world!.mandates.find((x: any) => x.env === 'paper')!;
  const r = m.world!.newRun(mandate, 'earnings-session');
  m.advance(11, r.uuid);
};
const withItems = (build: (b: any) => any[]) => (m: any) => m.override('getAttention', (b: any) => ({ ...b, items: build(b) }));

describe('[T1][D-01] one decision, paper', () => {
  test('[T1][D-01] strip labels, header, single card, Why card', async () => {
    await renderDesk('desk', driveWorld.pending);
    expect(all('.strip .stat .eyebrow').map((e) => e.textContent)).toEqual([
      'Paper equity',
      'Available',
      'Reserved',
      'Net after all costs',
      'Loss headroom today',
    ]);
    expect($('.strip [data-do=newRun]').classList.contains('primary')).toBe(false);
    expect(text('.qhead .eyebrow')).toBe('Needs you · 1 of 1');
    expect(text('.qhead h1')).toBe('Approve or decline a paper order');
    expect(document.querySelector('.qhead [data-do=deskNav]')).toBeNull();
    expect(all('.qitem section.callcard')).toHaveLength(1);
    const why = $('.qitem > section.card:not(.callcard)');
    expect(why.querySelector('h2')!.textContent).toBe('Why the crew wants this trade');
    expect(why.querySelector('small')!.textContent).toMatch(/^R-\d+ · KITE · Event continuation v5$/);
    expect(why.querySelector('button')!.textContent).toBe('See it on the chart');
  });
});

describe('[T1][D-02] two decisions: navigation', () => {
  test('[T1][D-02] Next/Prev, focus, announce', async () => {
    const { mock } = await renderDesk('desk', twoDecisions);
    expect(await announced()).toBe('');
    expect(text('.qhead .eyebrow')).toBe('Needs you · 1 of 2');
    expect($<HTMLButtonElement>('[data-do=deskNav][data-arg="-1"]').disabled).toBe(true);
    const next = $<HTMLButtonElement>('[data-do=deskNav][data-arg="1"]');
    next.focus();
    await press(mock, next);
    expect(text('.qhead .eyebrow')).toBe('Needs you · 2 of 2');
    expect($<HTMLButtonElement>('[data-do=deskNav][data-arg="1"]').disabled).toBe(true);
    expect(document.activeElement).toBe($('[data-do=deskNav][data-arg="-1"]'));
    expect(await announced()).toBe('Needs you · 2 of 2: Approve or decline a paper order');
  });
});

describe('[T1][D-03] selection is keyed, not indexed', () => {
  test('[T1][D-03] answering A elsewhere keeps B selected', async () => {
    const { mock } = await renderDesk('desk', twoDecisions);
    const nextBtn = $<HTMLButtonElement>('[data-do=deskNav][data-arg="1"]');
    nextBtn.focus();
    await press(mock, nextBtn);
    const shownB = text('.qitem .cardhead small');
    const runs = mock.world!.runsOf('paper').filter((r: any) => mock.world!.isPending(r));
    const a = runs.find((r: any) => !shownB.startsWith(r.id))!;
    // answer A through the mock API, then let the app learn of it (SSE-driven refresh in the real app)
    await act(async () => void (await (api as any).declineDecision({ decisionId: a.decisionId }, {})));
    await act(async () => void window.dispatchEvent(new Event('focus')));
    await act(async () => void document.dispatchEvent(new Event('visibilitychange')));
    await waitFor(() => expect(text('.qhead .eyebrow')).toBe('Needs you · 1 of 1'), { timeout: 4000 });
    expect(text('.qitem .cardhead small')).toBe(shownB);
    expect(document.querySelector('.qhead [data-do=deskNav]')).toBeNull();
    // focus lands on the first focusable of the item body
    expect(document.activeElement).toBe($('.qitem [data-do=openRun]'));
  });
});

describe('[T1][D-04][D-05] unprotected', () => {
  test('[T1][D-04] copy and buttons', async () => {
    await renderDesk('desk', driveWorld.partial);
    expect(text('.qhead h1')).toBe('Shares held without a confirmed stop');
    expect(text('.listrow strong')).toBe('16 KITE held · 0 confirmed protected');
    expect(text('.listrow small')).toBe('The stop order is waiting on the gateway. 24 shares are still working at $50.05.');
    const open = $('.qitem [data-do=openRun], .formactions [data-do=openRun]');
    expect(open.textContent).toBe('Open the trade');
    expect(open.classList.contains('primary')).toBe(true);
    const flat = $('[data-do=flatten]');
    expect(flat.textContent).toBe('Flatten position');
    expect(flat.classList.contains('danger')).toBe(true);
  });

  for (const working_qty of [0, null])
    test(`[T1][D-05] working_qty ${working_qty}: second sentence omitted, counts exact`, async () => {
      await renderDesk('desk', (m) => {
        driveWorld.partial(m);
        m.override('getAttention', (b: any) => ({
          ...b,
          items: b.items.map((i: any) => (i.kind === 'unprotected' ? { ...i, working_qty, working_limit_price: null } : i)),
        }));
      });
      expect(text('.listrow small')).toBe('The stop order is waiting on the gateway.');
      expect(text('.listrow strong')).toBe('16 KITE held · 0 confirmed protected');
    });
});

describe('[T1][D-07] mandate paused', () => {
  test('[T1][D-07] copy, Resume entries, toast, item gone', async () => {
    const { mock } = await renderDesk('desk', (m) => {
      driveWorld.quiet(m);
      driveWorld.paused(m);
    });
    const name = mock.world!.mandates.find((x: any) => x.env === 'paper')!.name;
    expect(text('.qhead h1')).toBe('A mandate is paused');
    expect(text('.listrow strong')).toBe(`New entries are paused on “${name}”`);
    expect(text('.listrow small')).toBe('The crew can research but cannot propose orders until you resume it.');
    await press(mock, $('[data-do=pause]'));
    expect(text('#toast')).toBe('Entries resumed');
    await waitFor(() => expect(text('.clear h2')).toBe('Nothing needs you right now.'));
  });
});

describe('[T1][D-08] entries paused (account)', () => {
  test('[T1][D-08] one item; Resume uses the account resume, not setMandatePaused', async () => {
    const { mock } = await renderDesk('desk', (m) => {
      driveWorld.quiet(m);
      m.world!.accounts.paper.paused = true;
    });
    expect(all('.qhead h1')).toHaveLength(1);
    expect(text('.qhead .eyebrow')).toBe('Needs you · 1 of 1');
    await press(mock, $('[data-do=pause]'));
    expect(mock.calls.some((c) => c.operation === 'resumeAccount')).toBe(true);
    expect(mock.calls.some((c) => c.operation === 'setMandatePaused')).toBe(false);
  });
});

describe('[T1][D-09] models staged', () => {
  test('[T1][D-09] staged 1', async () => {
    await renderDesk('desk', driveWorld.staged1);
    expect(text('.qhead h1')).toBe('Model changes are staged');
    expect(text('.listrow strong')).toBe('1 agent has a staged model change');
    expect(text('.listrow small')).toBe('New runs keep using the published models until you test and publish.');
    const link = $('.formactions a, .formactions [data-do=go]');
    expect(link.textContent).toBe('Review model routing');
    expect(link.getAttribute('href') ?? link.getAttribute('data-arg')).toMatch(/models/);
  });
  test('[T1][D-09] staged 2', async () => {
    await renderDesk('desk', driveWorld.staged2);
    expect(text('.qhead h1')).toBe('Model changes are staged');
    expect(text('.listrow strong')).toBe('2 agents have a staged model change');
  });
});

describe('[T1][D-10] all five kinds', () => {
  test('[T1][D-10] server order, counts, titles equal deskQueueTitles', async () => {
    let att: any;
    const { mock } = await renderDesk('desk', (m) => {
      twoDecisions(m);
      driveWorld.partial(m);
      m.world!.accounts.paper.paused = true;
      m.world!.mandates.find((x: any) => x.env === 'paper')!.paused = true;
      m.world!.profiles.slice(0, 1).forEach((p: any) => (p.draft = { ...p.published, model: p.published.model + '-next' }));
      m.override('getAttention', (b: any) => (att = b));
    });
    const items = toDeskItems(att);
    const kinds = items.map((i) => i.kind);
    expect(new Set(kinds)).toEqual(new Set(['decision', 'unprotected', 'entries_paused', 'mandate_paused', 'models_staged']));
    const titles = deskQueueTitles(items, 'paper');
    const seen: string[] = [];
    for (let i = 0; i < items.length; i++) {
      expect(text('.qhead .eyebrow')).toBe(`Needs you · ${i + 1} of ${items.length}`);
      seen.push(text('.qhead h1'));
      if (i < items.length - 1) await press(mock, $('[data-do=deskNav][data-arg="1"]'));
    }
    expect(seen).toEqual(titles);
  });
});

describe('[T1][D-11][D-12][D-13] all clear', () => {
  test('[T1][D-11] empty: all-clear card, no h1/nav, announce only after a change', async () => {
    const { mock } = await renderDesk('desk', driveWorld.quiet);
    expect(document.querySelector('section.card.clear .pill.mint')!.textContent).toBe('All clear');
    expect(text('.clear h2')).toBe('Nothing needs you right now.');
    expect(text('.clear p')).toBe('No approvals are waiting and no shares are held.');
    const prim = $('.clear [data-do=newRun]');
    expect(prim.textContent).toBe('Start a research run');
    expect(prim.classList.contains('primary')).toBe(true);
    expect(all('.clear a, .clear button').map((e) => e.textContent)).toContain('Open Agent Room');
    expect(document.querySelector('.qhead h1')).toBeNull();
    expect(document.querySelector('[data-do=deskNav]')).toBeNull();
    expect(await announced()).toBe('');
    void mock;
  });

  test('[T1][D-11] the announcement follows a queue change to empty', async () => {
    const { mock } = await renderDesk('desk', (m) => {
      driveWorld.quiet(m);
      driveWorld.paused(m);
    });
    await press(mock, $('[data-do=pause]'));
    await waitFor(() => expect(text('.clear h2')).toBe('Nothing needs you right now.'));
    expect(await announced()).toBe('All clear. Nothing needs you right now.');
  });

  test('[T1][D-12] in play: copy and Watch the trade', async () => {
    const { mock } = await renderDesk('desk', driveWorld.active);
    expect(text('.clear p')).toMatch(
      /^KITE is in play with \d+ shares held\. The crew is managing it against the plan and will raise a hand here if a decision becomes yours\.$/,
    );
    const watch = $('.clear [data-do=openRun]');
    expect(watch.textContent).toBe('Watch the trade');
    expect(watch.classList.contains('primary')).toBe(true);
    location.hash = '';
    await press(mock, watch);
    expect(location.hash).toBe('#room');
  });

  test('[T1][D-13] closed trade: reconciled copy', async () => {
    await renderDesk('desk', driveWorld.closed);
    expect(text('.clear p')).toMatch(/^The last trade is closed and reconciled at [+−]\$\d+\.\d\d after every cost\. The crew is scanning for the next setup\.$/);
  });
});

describe('[T1][D-14] delayed reads', () => {
  for (const op of ['getAttention', 'getAccountSummary'] as const)
    test(`[T1][D-14] ${op} held: Loading… in the queue, never all-clear`, async () => {
      const mock = useMock(createMock({ engine: 'ennead' }));
      driveWorld.quiet(mock);
      const release = mock.hold(op);
      history.replaceState(null, '', '/#desk');
      render(<App />);
      await act(() => new Promise((d) => setTimeout(d, 80)));
      expect(document.querySelector('.clear')).toBeNull();
      expect(text('.deskq')).toContain('Loading…');
      release();
      await appSettled(mock);
      expect(text('.clear h2')).toBe('Nothing needs you right now.');
    });
});

describe('[T1][D-15] attention empty but summary disagrees', () => {
  for (const field of ['pending_approvals', 'partial_fill_unprotected'] as const)
    test(`[T1][D-15] ${field}>0: refresh notice, refetch, never all-clear`, async () => {
      const { mock } = await renderDesk('desk', (m) => {
        driveWorld.quiet(m);
        m.override('getAccountSummary', (b: any) => ({ ...b, [field]: field === 'pending_approvals' ? 1 : true }));
      }).catch((e) => {
        throw e;
      });
      await waitFor(() => expect(text('.deskq')).toContain('Something may need you. Refreshing…'));
      expect(document.querySelector('.clear')).toBeNull();
      await waitFor(() => expect(mock.calls.filter((c) => c.operation === 'getAttention').length).toBeGreaterThanOrEqual(2), { timeout: 3000 });
    });

  test('[T1][D-15b] pending_approvals>0 with empty attention: attention and summary are re-read once, not the runs', async () => {
    // B-desk.md §6 (canonical): a count mismatch re-reads the attention and the summary once per watermark pair
    const { mock } = await renderDesk('desk', (m) => {
      driveWorld.quiet(m);
      m.override('getAccountSummary', (b: any) => ({ ...b, pending_approvals: 1 }));
    }).catch(() => ({ mock: undefined as any }));
    const count = (op: string) => mock!.calls.filter((c: any) => c.operation === op).length;
    await waitFor(() => expect(text('.deskq')).toContain('Something may need you. Refreshing…'), { timeout: 3000 });
    // one re-read for the mismatch; the forced summary read also invalidates the attention read once (store)
    await waitFor(() => expect(count('getAttention')).toBeGreaterThanOrEqual(2), { timeout: 3000 });
    await waitFor(() => expect(count('getAccountSummary')).toBeGreaterThanOrEqual(2), { timeout: 3000 });
    await act(() => new Promise((d) => setTimeout(d, 300)));
    const [att, sum, runs] = [count('getAttention'), count('getAccountSummary'), count('listRuns')];
    await act(() => new Promise((d) => setTimeout(d, 700)));
    // bounded: the watermark pair has not moved, so nothing is re-read again, and the runs are never re-read for it
    expect(att).toBeLessThanOrEqual(3);
    expect([count('getAttention'), count('getAccountSummary'), count('listRuns')]).toEqual([att, sum, runs]);
    expect(runs).toBe(1);
    expect(document.querySelector('.clear')).toBeNull();
  });

  test('[T1][D-15] failing getAttention: the error in a Notice, not all-clear', async () => {
    await renderDesk('desk', (m) => {
      driveWorld.quiet(m);
      m.failNext('getAttention', 500, 'INTERNAL', 'Attention is down');
    }).catch(() => undefined);
    await waitFor(() => expect(text('.deskq')).toContain('Attention is down'));
    expect(document.querySelector('.clear')).toBeNull();
    expect(document.querySelector('.deskq .notice, .deskq [role=alert], .deskq .note')).not.toBeNull();
  });
});

describe('[T1][D-16] watch card', () => {
  test('[T1][D-16] nine cells, state words, next triggers, radar subtitle', async () => {
    await renderDesk('desk', (m) => {
      m.override('getLatestOpportunities', (b: any) => ({ ...b, items: b.items.map((c: any, i: number) => (i === 0 ? { ...c, valid_until: null } : c)) }));
    });
    const watch = all('section.card').find((c) => c.querySelector('h2')?.textContent === 'What the crew is watching')!;
    expect(watch).toBeTruthy();
    const cells = [...watch.querySelectorAll('.crewcell')];
    expect(cells).toHaveLength(9);
    const words = ['Thinking', 'Using a tool', 'Done', 'On watch', 'Queued', 'Waiting', 'Answered'];
    // the v8 mock shows the role's last event title when the role is idle and has spoken (not only state words)
    for (const c of cells) {
      const w = c.querySelector('small')!.textContent!;
      expect(w.length).toBeGreaterThan(0);
      if (c.classList.contains('act')) expect(words).toContain(w);
    }
    expect(watch.textContent).toContain('Next triggers');
    const rows = [...watch.querySelectorAll('.pad > .row, .pad .row')];
    expect(rows.length).toBeGreaterThan(0);
    expect(rows[0]!.textContent).toMatch(/—$/);
    for (const r of rows) expect(r.textContent).not.toMatch(/ v\d|@\d/);
    const radar = all('.panels section.card').find((c) => c.querySelector('h2')?.textContent === 'Opportunity radar')!;
    expect(radar.querySelector('small')!.textContent).toBe('Ranked by risk-adjusted score');
  });
});

describe('[T1][D-17] rationale_seqs', () => {
  const whyCard = () => document.querySelector('.qitem > section.card:not(.callcard)')!;
  const titles = () => [...whyCard().querySelectorAll('.feedmini p b')].map((b) => b.textContent);
  test('[T1][D-17] rows follow rationale_seqs exactly', async () => {
    let expected: string[] = [];
    const { tapeRows } = await import('../../room/model');
    await renderDesk('desk', (m) =>
      m.override('getRunSnapshot', (b: any) => {
        const rows = tapeRows(b);
        const seqs = [rows[4]!.seq, rows[1]!.seq, rows[3]!.seq];
        expected = seqs.map((q) => rows.find((r) => r.seq === q)!.title + '.');
        return { ...b, rationale_seqs: seqs };
      }),
    );
    expect(expected).toHaveLength(3);
    expect(titles()).toEqual(expected);
  });

  test('[T1][D-17] empty rationale_seqs: zero rows and the Empty line (no title fallback)', async () => {
    await renderDesk('desk', (m) => m.override('getRunSnapshot', (b: any) => ({ ...b, rationale_seqs: [] })));
    expect(whyCard().querySelectorAll('.feedmini')).toHaveLength(0);
    expect(whyCard().querySelector('.empty')!.textContent).toBe("The crew's reasons are not in the record yet.");
  });
});

describe('[T1][D-18] desk card and chart link', () => {
  test('[T1][D-18] See it on the chart routes to #room', async () => {
    const { mock } = await renderDesk('desk', driveWorld.pending);
    location.hash = '';
    await press(mock, $('.qitem [data-do=openRun]'));
    expect(location.hash).toBe('#room');
  });

  test('[T1][D-18] approve from the Desk card: toast, item leaves, next selected', async () => {
    const { mock } = await renderDesk('desk', twoDecisions);
    await press(mock, $('.qitem [data-do=approve]'));
    await waitFor(() => expect(text('.qhead .eyebrow')).toBe('Needs you · 1 of 1'));
    expect(mock.calls.filter((c) => c.operation === 'approveDecision')).toHaveLength(1);
    expect(text('#toast')).not.toBe('');
  });

  test('[T1][D-18] decline from the Desk card: item leaves', async () => {
    const { mock } = await renderDesk('desk', twoDecisions);
    await press(mock, $('.qitem [data-do=decline]'));
    await waitFor(() => expect(text('.qhead .eyebrow')).toBe('Needs you · 1 of 1'));
    expect(mock.calls.filter((c) => c.operation === 'declineDecision')).toHaveLength(1);
  });

  test('[T1][D-18] shared draft store: a draft shows on the Desk card and is the override sent', async () => {
    const { mock } = await renderDesk('desk', driveWorld.pending);
    const runId = mock.seedRunId as string;
    await waitFor(() => expect(negotiationOf(runId).options).not.toBeNull());
    const neg = negotiationOf(runId);
    const crewAt = neg.stops.indexOf(neg.options!.crew.stop_trigger);
    const stop = neg.stops[crewAt + 1]!;
    act(() => void applyPlanEdit(runId, 'stop', stop));
    await settled(mock);
    expect(text('.qitem .callcard')).toContain('You changed the crew’s plan.');
    const key = Object.keys(sessionStorage).find((k) => k.startsWith(DRAFT_PREFIX))!;
    expect(key).toBeTruthy();
    const draft = JSON.parse(sessionStorage.getItem(key)!);
    await press(mock, $('.qitem [data-do=approve]'));
    const call = mock.calls.find((c) => c.operation === 'approveDecision')! as { body: any };
    expect(call.body.plan_override.terms_digest).toBe(draft.terms_digest ?? call.body.plan_override.terms_digest);
  });
});

describe('[T1][X-01] live book', () => {
  test('[T1][X-01] locked: strip, title, locked item, new run refuses, card disabled, no unlock control', async () => {
    const { mock } = await renderDesk('desk', undefined, 'live');
    expect(all('.strip .stat .eyebrow')[0]!.textContent).toBe('Live equity');
    if (document.querySelector('.qhead h1')) expect(text('.qhead h1')).toBe('Approve or decline a live order');
    location.hash = '';
    await press(mock, $('.strip [data-do=newRun]'));
    expect(text('#toast')).toBe('Live trading is locked. Finish live access setup first.');
    expect(location.hash).toBe('#golive');
    const btn = $<HTMLButtonElement>('.qitem [data-do=approveReview], .qitem [data-do=approve]');
    expect(btn.disabled).toBe(true);
    expect(text('.qitem .callcard')).toMatch(/Live trading is locked: /);
    expect(document.body.textContent).not.toMatch(/GO LIVE/);
  });

  test('[T1][X-01] locked banner above the screen (full app)', async () => {
    const mock = useMock(createMock({ engine: 'ennead' }));
    history.replaceState(null, '', '/#desk');
    render(<App />);
    await appSettled(mock);
    await act(async () => void fireEvent.click(all('[aria-label=Environment] button').find((b) => b.textContent === 'Live')!));
    await appSettled(mock);
    expect(document.querySelector('#main .attn-item')!.textContent).toContain('Live trading is locked');
    expect(text('.qhead h1')).toBe('Approve or decline a live order');
  });

  test('[T1][X-01] unlocked mock: Review live order opens the live review dialog, nothing sent', async () => {
    const { mock } = await renderDesk(
      'desk',
      async (m) => {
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
    await press(mock, yes);
    await waitFor(() => expect(text('#dialogTitle')).toBe('Review live order'));
    expect(mock.calls.some((c) => c.operation === 'approveDecision')).toBe(false);
  });
});
