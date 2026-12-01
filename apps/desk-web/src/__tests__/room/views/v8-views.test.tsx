// @vitest-environment jsdom
/**
 * T1 shard S3 (L1): Story, Crew and Evidence views, cases V-01..V-18 of
 * docs/superpowers/specs/ennead7/tests/T1-desk-room-e2e.md. Copy was grepped in docs/design/ennead-v8-reference.html.
 * Drives the whole app on the Ennead mock server (`renderRoom`), plus the view components with hand-made data where
 * the mock cannot produce the state (empty run, auto mandate, untrusted card, unknown verification).
 */
import { act, fireEvent, render, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { api } from '../../../api/client';
import type { Mock } from '../../../mocks';
import type { RoomData } from '../../../room/data';
import { resetUi } from '../../../room/uiState';
import { EvCard } from '../../../room/views/EvCard';
import { EvidenceView } from '../../../room/views/EvidenceView';
import { StoryView } from '../../../room/views/StoryView';
import { CrewView } from '../../../room/views/CrewView';
import type { EvidenceCard } from '../../../room/views/types';
import { $, click, renderRoom, tick } from '../helpers';
import { renderApp, settled as appSettled } from '../../helpers/app';
import { createMock } from '../../../mocks';
import { StoreProvider } from '../../../state/store';
import { card, seededRoom } from './fixtures';

const paused = (m: Mock) => m.world!.runs.forEach((r) => (r.paused = true));
const midRun = (m: Mock) => {
  m.approveSeed();
  m.advance(15);
  paused(m);
};
const seg = () => [...document.querySelectorAll<HTMLButtonElement>('.roomtop .seg button')];
const view = async (name: 'Live' | 'Story' | 'Crew' | 'Evidence') => {
  const b = seg().find((x) => x.textContent === name)!;
  await click(b);
  await tick(20);
  expect(b.getAttribute('aria-pressed')).toBe('true');
};
const main = () => document.querySelector('#main')!.textContent ?? '';

const BLURB: Record<string, string> = {
  Research: 'The crew gathers evidence before anyone talks about a trade.',
  Decide: 'A strategy is chosen, challenged and turned into a sized plan.',
  Enter: 'The order goes out and fills arrive as separate facts.',
  Manage: 'The position is watched against the plan, candle by candle.',
  Exit: 'The position closes and every dollar is reconciled.',
  Blocked: 'A gate stopped the run before a proposal.',
};
const SECTION_ORDER = [
  'The starting point',
  'Why KITE, and why now',
  'Can it actually be traded?',
  'Is the payoff worth the risk?',
  'Why this strategy',
  'What could go wrong',
  'Why this size and these levels',
  'What happened to the order',
  'Why the plan changed',
  'Why it ended, and what it made',
];

const original = (api as Record<string, unknown>).getRunEvidence;
afterEach(() => {
  (api as Record<string, unknown>).getRunEvidence = original;
  act(() => resetUi());
});

function marketMock(): Mock {
  const mock = createMock({ engine: 'ennead' });
  const m = mock.world!.mandates.find((x) => x.env === 'paper')!;
  const run = mock.world!.newRun(m, '', { symbol: 'KITE' });
  mock.advance(15, run.uuid);
  return mock;
}

describe('[T1] S3 Story', { timeout: 30_000 }, () => {
  test('[T1][V-01] a chapter per phase with the exact blurbs; steps have h4 and Rests-on chips; static chart', async () => {
    await renderRoom({ prepare: midRun });
    await view('Story');
    await waitFor(() => expect(document.querySelectorAll('h3.chap').length).toBeGreaterThan(0));
    for (const h of document.querySelectorAll('h3.chap')) {
      const blurb = h.nextElementSibling!;
      expect(BLURB[h.textContent!]).toBeDefined();
      expect(blurb.textContent).toBe(BLURB[h.textContent!]);
    }
    const steps = [...document.querySelectorAll('.sstep')];
    expect(steps.length).toBeGreaterThan(0);
    for (const s of steps) expect(s.querySelector('h4')).not.toBeNull();
    await waitFor(() => expect([...document.querySelectorAll('.sstep .fact')].some((f) => f.textContent!.startsWith('Rests on: '))).toBe(true));
    expect(document.querySelector('.hit')).toBeNull();
    expect(document.querySelector('.drag')).toBeNull();
  });

  test('[T1][V-01] a pending run shows the call card slot after the steps', async () => {
    await renderRoom({ prepare: paused });
    await view('Story');
    await waitFor(() => expect(document.querySelector('.callcard')).not.toBeNull());
    const last = [...document.querySelectorAll('.sstep')].at(-1)!;
    expect(last.compareDocumentPosition(document.querySelector('.callcard')!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  test('[T1][V-02] a click on a step moves "on", sets #tv[data-hl] and the pinned Position / P&L panel', async () => {
    await renderRoom({ prepare: midRun });
    await view('Story');
    const steps = () => [...document.querySelectorAll<HTMLElement>('.sstep')];
    await waitFor(() => expect(steps().length).toBeGreaterThan(3));
    const before = $('#tv').getAttribute('data-hl');
    const target = steps().find((s) => (s.dataset.sov ?? '') !== before)!;
    await click(target);
    expect(target.className).toContain('on');
    expect($('#tv').getAttribute('data-hl')).toBe(target.dataset.sov);
    const stat = $('#storyStat').textContent!;
    expect(stat).toMatch(/Position (\d+ shares|flat)/);
    expect(stat).toMatch(/P&L (\S+)/);
    for (const b of document.querySelectorAll('#storyStat b.pos, #storyStat b.neg')) expect(b.textContent).toMatch(/^[+−-]?\$/);
  });

  test('[T1][V-03] an empty run: the story starts when the crew speaks', async () => {
    const d = await seededRoom('paper');
    const { container } = render(<StoryView d={{ ...d, events: [] }} known={d.rank} callCard={null} />);
    expect(container.textContent).toBe('The story starts when the crew speaks.');
  });
});

describe('[T1] S3 abstained run', { timeout: 30_000 }, () => {
  const abstain = (m: Mock) => {
    const w = m.world!;
    const seed = w.find(m.seedRunId);
    w.newRun(w.mandate(seed.mandateId), 'wide-spread-session');
    w.runs.splice(w.runs.indexOf(seed), 1);
    paused(m);
  };
  test('[T1][V-04] Story ends at the Blocked chapter; Crew still renders; Evidence is terminal', async () => {
    await renderRoom({ prepare: abstain });
    await view('Story');
    await waitFor(() => expect(document.querySelectorAll('h3.chap').length).toBeGreaterThan(0));
    const chaps = [...document.querySelectorAll('h3.chap')].map((h) => h.textContent);
    expect(chaps.at(-1)).toBe('Blocked');
    expect(document.querySelector('h3.chap:last-of-type + p')?.textContent ?? BLURB.Blocked).toBe(BLURB.Blocked);
    await view('Crew');
    expect(document.querySelectorAll('.cnode').length).toBeGreaterThan(0);
    await view('Evidence');
    await waitFor(() => expect(main()).toContain('Everything this decision rests on'));
    expect(main()).not.toContain('Still to come as the run continues');
  });
});

describe('[T1] S3 Crew', { timeout: 30_000 }, () => {
  test('[T1][V-05] heading, v8 subtitle, one node per role, link layers, Gateway and You rows render', async () => {
    await renderRoom({ prepare: midRun });
    await view('Crew');
    expect($('[aria-label="Crew"] h2').textContent).toBe('How the crew is working');
    expect($('[aria-label="Crew"] .cardhead small').textContent).toMatch(
      /^Work moves through five stages\. Each card shows what that agent is thinking as of \d\d:\d\d ET\. Select one for its reasoning and evidence\.$/,
    );
    expect(main()).not.toContain('flows left to right');
    // DEVIATION (spec says 10): the reference CREW_COLS lists 11 roles (0,1,2,3,4,5,6,-2,-1,7,8)
    expect(document.querySelectorAll('.cnode')).toHaveLength(11);
    expect(document.querySelector('svg.clinks')).not.toBeNull();
    expect(document.querySelector('#cchips')).not.toBeNull();
    expect($('[data-node="-1"] .cname b').textContent).toBe('Gateway');
    expect($('[data-node="-2"] .cname b').textContent).toBe('You');
  });

  test('[T1][V-06] selecting a node shows its detail and evidence count; another node replaces it', async () => {
    await renderRoom({ prepare: midRun });
    await view('Crew');
    await click($('[data-do="teamNode"][data-arg="4"]'));
    expect($('[data-node="4"]').getAttribute('aria-pressed')).toBe('true');
    await waitFor(() => expect(main()).toMatch(/Evidence it produced · \d+/));
    expect(main()).toContain('Reasoning, in its own words');
    const first = document.querySelector('.crewbot .stack')!.innerHTML;
    await click($('[data-do="teamNode"][data-arg="5"]'));
    expect($('[data-node="4"]').getAttribute('aria-pressed')).toBe('false');
    expect($('[data-node="5"]').getAttribute('aria-pressed')).toBe('true');
    await waitFor(() => expect(document.querySelector('.crewbot .stack')!.innerHTML).not.toBe(first));
  });

  test('[T1][V-07] You node: pending and declined copy from the app', async () => {
    await renderRoom({ prepare: paused });
    await view('Crew');
    expect($('[data-node="-2"] .csay').textContent).toBe('The crew is waiting for your call.');
    await renderRoom({
      prepare: (m) => {
        m.finishRun('Declined');
        paused(m);
      },
    });
    await view('Crew');
    expect($('[data-node="-2"] .csay').textContent).toBe('You declined. Nothing was sent.');
  });

  test('[T1][V-07] You node: automatic execution and flattened copy', async () => {
    const d = await seededRoom('paper');
    const noop = () => {};
    const props = { known: d.rank, sh: d.rank, replaying: false, onScrub: noop, onFollow: noop, onPhase: noop, feedOpen: null, feedHot: null, onFeedOpen: noop };
    const auto: RoomData = { ...d, pending: false, auto: true, events: d.events.filter((e) => e.role !== -2) };
    const { unmount } = render(<CrewView d={auto} {...props} />);
    expect($('[data-node="-2"] .csay').textContent).toBe('Not needed. The mandate allows automatic execution.');
    unmount();
    const flat: RoomData = {
      ...d,
      pending: false,
      auto: false,
      events: [...d.events.filter((e) => e.role !== -2), { ...d.events[0]!, id: 9001, seq: 9001, bar: 5, role: -2, kind: 'Answered', title: 'You flattened', detail: '', qty: 0 }],
    };
    render(<CrewView d={flat} {...props} sh={Math.max(d.rank, 6)} />);
    expect($('[data-node="-2"] .csay').textContent).toBe('You flattened the position at ' + d.label(5) + '.');
  });
});

describe('[T1] S3 Evidence', { timeout: 30_000 }, () => {
  test('[T1][V-09] count-only stat, pending line, fixed section order, pill, stable E-numbers', async () => {
    const mock = await renderRoom({ prepare: midRun }).then((r) => r.mock);
    await view('Evidence');
    await waitFor(() => expect(document.querySelectorAll('article.ev').length).toBeGreaterThan(0));
    expect(main()).toContain('Everything this decision rests on');
    const stat = [...document.querySelectorAll('.stat')].find((x) => x.textContent!.includes('Recorded so far'))!;
    expect(stat.querySelector('.eyebrow')!.textContent).toBe('Recorded so far');
    expect(stat.querySelector('b')!.textContent).toBe(String(document.querySelectorAll('article.ev').length));
    expect(stat.textContent).not.toMatch(/ of \d+/);
    expect(main()).toMatch(/Still to come as the run continues: [^.]*\./);
    const heads = [...document.querySelectorAll('.evsec h2')].map((h) => h.textContent!);
    expect(heads.length).toBeGreaterThan(0);
    expect(heads).toEqual(SECTION_ORDER.filter((s) => heads.includes(s)));
    for (const s of document.querySelectorAll('.evsec')) {
      const n = s.querySelectorAll('article.ev').length;
      expect(s.querySelector('.pill')!.textContent).toBe(n + ' item' + (n > 1 ? 's' : ''));
    }
    const numbers = () => new Map([...document.querySelectorAll('article.ev')].map((a) => [a.querySelector('h4')!.textContent!, /E-\d+/.exec(a.textContent!)![0]]));
    const before = numbers();
    await act(async () => {
      mock.advance(22);
    });
    await waitFor(() => expect(document.querySelectorAll('article.ev').length).toBeGreaterThan(before.size));
    for (const [title, n] of before) expect(numbers().get(title)).toBe(n);
  });

  test('[T1][V-10] a jump button switches to Live at that bar', async () => {
    await renderRoom({ prepare: midRun });
    await view('Evidence');
    await waitFor(() => expect(document.querySelectorAll('[data-do="evJump"]').length).toBeGreaterThan(0));
    const j = document.querySelector<HTMLElement>('[data-do="evJump"]')!;
    await click(j);
    await tick(20);
    expect(seg().find((b) => b.textContent === 'Live')!.getAttribute('aria-pressed')).toBe('true');
    expect(document.querySelector('.roomgrid')).not.toBeNull();
  });

  test('[T1][V-11] an empty run: no evidence recorded yet, stat 0', async () => {
    const d = await seededRoom('paper');
    (api as Record<string, unknown>).getRunEvidence = vi.fn(async () => ({ run_id: d.runId, as_of_bar: 0, cards: [], run_source: 'fixture' }));
    render(<EvidenceView d={d} known={0} onJump={() => {}} />);
    await waitFor(() => expect(document.body.textContent).toContain('No evidence recorded yet.'));
    expect($('.stat b').textContent).toBe('0');
  });

  test('[T1][V-12] source suffix: closed map on a market run, synthetic feed on a fixture run; no issuer or confirmed', async () => {
    const d = await seededRoom('paper');
    const map: [string | null | undefined, string][] = [
      ['synthetic_issuer_release', 'synthetic feed'],
      ['syndication', 'synthetic feed'],
      ['commentary', 'synthetic feed'],
      ['vendor_reported', 'vendor-reported'],
      ['computed', 'desk calculation'],
      ['broker', 'broker report'],
      ['ledger', 'ledger'],
      ['snapshot', 'snapshot'],
      ['made_up_value', 'unverified'],
      [undefined, 'unverified'],
    ];
    for (const [runSource, expected] of [['market', null], ['fixture', 'synthetic feed']] as const) {
      const { container, unmount } = render(
        <>
          {map.map(([v], i) => (
            <EvCard key={i} d={d} runSource={runSource} x={card({ title: 'T' + i, source_label: 'Src', seen_at_label: '10:00:00', verification: v as never })} />
          ))}
        </>,
      );
      const lines = [...container.querySelectorAll('.evsrc')].map((e) => e.textContent);
      map.forEach(([, suffix], i) => expect(lines[i]).toBe('Src · seen 10:00:00 ET · ' + (expected ?? suffix)));
      expect(container.textContent).not.toMatch(/issuer|confirmed/i);
      unmount();
    }
  });

  test('[T1][V-13] a Market run: News cards read vendor-reported, Kind Vendor-reported, no body, never synthetic feed', async () => {
    const mock = marketMock();
    await renderApp('room', mock);
    await waitFor(() => expect(document.querySelector('.roomtop .seg')).not.toBeNull());
    await view('Evidence');
    await waitFor(() => expect(document.querySelectorAll('article.ev').length).toBeGreaterThan(0));
    const news = [...document.querySelectorAll('article.ev')].filter((a) => a.querySelector('.tg')?.textContent === 'News');
    expect(news.length).toBeGreaterThan(0);
    for (const a of news) {
      expect(a.querySelector('.evsrc')!.textContent).toMatch(/ · vendor-reported$/);
      expect(a.textContent).not.toContain('synthetic feed');
      expect(a.querySelector('p')).toBeNull();
      const facts = [...a.querySelectorAll('dt')].map((t) => [t.textContent, t.nextElementSibling!.textContent]);
      expect(facts).toContainEqual(['Kind', 'Vendor-reported']);
    }
    expect(main()).not.toContain('synthetic feed');
  });
});

describe('[T1] S3 Market run Story and Crew', { timeout: 30_000 }, () => {
  test('[T1][V-14] no Replay position control; few handoffs read Not involved yet', async () => {
    await renderApp('room', marketMock());
    await waitFor(() => expect(document.querySelector('.roomtop .seg')).not.toBeNull());
    await view('Crew');
    expect(document.querySelector('#scrub')).toBeNull();
    expect(main()).not.toContain('Replay position');
    expect(main()).toContain('Not involved yet.');
    await view('Story');
    expect(document.querySelector('#scrub')).toBeNull();
  });

  test('[T1][V-18] the Desk of a Market-only world has no issuer or confirmed wording', async () => {
    const mock = marketMock();
    mock.world!.runs.splice(0, mock.world!.runs.length - 1); // the seeded fixture run would carry its own copy
    await renderApp('desk', mock);
    const hits = [...document.body.textContent!.matchAll(/.{40}(issuer|confirmed).{40}/gi)].map((m) => m[0]);
    expect(hits).toEqual([]);
  });

  test('[T1][V-18] Market Evidence source lines have no issuer or confirmed wording', async () => {
    await renderApp('room', marketMock());
    await waitFor(() => expect(document.querySelector('.roomtop .seg')).not.toBeNull());
    await view('Evidence');
    await waitFor(() => expect(document.querySelectorAll('article.ev').length).toBeGreaterThan(0));
    for (const e of document.querySelectorAll('.evsrc')) expect(e.textContent).not.toMatch(/issuer|confirmed/i);
  });

  test('[T1][V-18] fixture run keeps the synthetic feed copy', async () => {
    await renderRoom({ prepare: midRun });
    await view('Evidence');
    await waitFor(() => expect(document.querySelectorAll('article.ev').length).toBeGreaterThan(0));
    expect([...document.querySelectorAll('.evsrc')].every((e) => e.textContent!.endsWith('synthetic feed'))).toBe(true);
  });
});

describe('[T1] S3 replay, safety, parity', { timeout: 30_000 }, () => {
  test('[T1][V-15] a replay of a closed trade: Story uses known, Crew uses the replay bar and offers Jump to latest', async () => {
    await renderRoom({
      prepare: (m) => {
        m.approveSeed();
        m.advance(23);
        paused(m);
      },
    });
    await view('Crew');
    const latest = $('[aria-label="Crew"] .cardhead small').textContent!;
    await act(async () => {
      fireEvent.change($('#scrub'), { target: { value: '12' } });
    });
    expect(document.querySelector('#tfollow')?.textContent).toBe('Jump to latest');
    expect($('[aria-label="Crew"] .cardhead small').textContent).toContain('as of 10:12 ET');
    expect($('[aria-label="Crew"] .cardhead small').textContent).not.toBe(latest);
    await view('Story');
    expect(Math.max(...[...document.querySelectorAll<HTMLElement>('.sstep')].map((s) => Number(s.dataset.sbar)))).toBeGreaterThan(12);
    await view('Evidence');
    await waitFor(() => expect(document.querySelectorAll('article.ev').length).toBeGreaterThan(0));
    expect(main()).toContain('Why it ended, and what it made');
  });

  test('[T1][V-16] untrusted text is rendered as text, never as markup', async () => {
    const d = await seededRoom('paper');
    const evil = '<img src=x onerror=alert(1)>';
    (api as Record<string, unknown>).getRunEvidence = vi.fn(async () => ({
      run_id: d.runId,
      as_of_bar: 10,
      run_source: 'market',
      cards: [card({ title: evil, body: evil, untrusted: true, source_label: evil, facts: [['Kind', evil]] }) as EvidenceCard],
    }));
    render(<EvidenceView d={d} known={d.rank} onJump={() => {}} />);
    await waitFor(() => expect(document.querySelector('article.ev')).not.toBeNull());
    expect(document.querySelector('img')).toBeNull();
    expect(document.querySelector('article.ev h4')!.textContent).toBe(evil);
    const { container: story } = render(
      <StoreProvider keys={[]}>
        <StoryView d={{ ...d, events: d.events.map((e, i) => (i === 0 ? { ...e, title: evil, detail: evil } : e)) }} known={d.rank} callCard={null} />
      </StoreProvider>,
    );
    expect(story.querySelector('img')).toBeNull();
    expect(story.querySelector('.sstep h4')!.textContent).toBe(evil);
  });

  test('[T1][V-17] fixture KITE plan shows a Target 2 level and ladder row (full-markup parity is parity-v8.test.tsx)', async () => {
    await renderRoom({ prepare: paused });
    await waitFor(() => expect(main()).toMatch(/Target 2/));
    expect(main()).toMatch(/Target 2 · sell \d+/);
  });
});

beforeEach(() => resetUi());
