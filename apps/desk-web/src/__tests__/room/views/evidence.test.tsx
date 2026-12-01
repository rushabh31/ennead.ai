/**
 * Evidence view and cards: section order, the count-only header, the pending line, the jump, the provenance suffix
 * map (rulings §2) and the vendor wording rule (no UI-composed "issuer"/"confirmed" about vendor news, rulings §5).
 */
import { act, fireEvent, render, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { api } from '../../../api/client';
import type { RoomData } from '../../../room/data';
import { resetUi } from '../../../room/uiState';
import { AgentPanel } from '../../../room/views/AgentPanel';
import { cardSuffix, PROVENANCE, provenance, sourceLine } from '../../../room/views/copy';
import { EvCard, EvidenceBehind } from '../../../room/views/EvCard';
import { EvidenceView } from '../../../room/views/EvidenceView';
import { StoryView } from '../../../room/views/StoryView';
import { ThinkCard } from '../../../room/views/Thought';
import type { EvidenceCard } from '../../../room/views/types';
import { card, seededRoom, thought, withExtras } from './fixtures';

vi.mock('../../../room/Chart', () => ({ Chart: () => <div className="chart-stub" /> }));

const original = (api as Record<string, unknown>).getRunEvidence;
const serve = (cards: EvidenceCard[], run_source?: 'fixture' | 'market') => {
  const fn = vi.fn(async () => ({ run_id: 'r', as_of_bar: 23, cards, ...(run_source ? { run_source } : {}) }));
  (api as Record<string, unknown>).getRunEvidence = fn;
  return fn;
};
let d: RoomData;
beforeEach(async () => {
  resetUi();
  d = await seededRoom('paper');
});
afterEach(() => {
  (api as Record<string, unknown>).getRunEvidence = original;
  act(() => resetUi());
});

describe('provenance suffix map (rulings §2)', () => {
  test.each([
    ['synthetic_issuer_release', 'synthetic feed'],
    ['syndication', 'synthetic feed'],
    ['commentary', 'synthetic feed'],
    ['vendor_reported', 'vendor-reported'],
    ['computed', 'desk calculation'],
    ['broker', 'broker report'],
    ['ledger', 'ledger'],
    ['snapshot', 'snapshot'],
    ['primary_source', 'unverified'],
    ['issuer_confirmed', 'unverified'],
    ['', 'unverified'],
    ['toString', 'unverified'],
  ])('%s → %s', (v, out) => {
    expect(provenance(v)).toBe(out);
  });
  test('missing → unverified; no value says issuer or confirmed', () => {
    expect(provenance(null)).toBe('unverified');
    expect(provenance(undefined)).toBe('unverified');
    expect(Object.values(PROVENANCE).some((s) => /issuer|confirmed/i.test(s))).toBe(false);
    expect(sourceLine({ source_label: 'Benzinga', seen_at_label: '10:04:10', verification: 'vendor_reported' })).toBe(
      'Benzinga · seen 10:04:10 ET · vendor-reported',
    );
  });
});

const ALL = ['synthetic_issuer_release', 'syndication', 'commentary', 'vendor_reported', 'computed', 'broker', 'ledger', 'snapshot', 'bogus', null];

describe('fixture runs (rulings §18): every card reads synthetic feed', () => {
  test.each(ALL.map((v) => [String(v)] as const))('fixture · %s → synthetic feed', (v) => {
    const verification = v === 'null' ? null : v;
    expect(cardSuffix(verification, 'fixture')).toBe('synthetic feed');
    expect(sourceLine({ source_label: 'Desk', seen_at_label: '10:05:00', verification: verification as never }, 'fixture')).toBe(
      'Desk · seen 10:05:00 ET · synthetic feed',
    );
  });
  test('market (and an unknown source) keep the closed map per verification', () => {
    for (const v of ALL) {
      expect(cardSuffix(v, 'market')).toBe(provenance(v));
      expect(cardSuffix(v, undefined)).toBe(provenance(v));
    }
    expect(cardSuffix('computed', 'market')).toBe('desk calculation');
    expect(cardSuffix('broker', 'market')).toBe('broker report');
  });
  test('EvCard follows the room when no run source is given, and the evidence read when it is', () => {
    const x = card({ verification: 'computed', source_label: 'Desk', seen_at_label: '10:05:00' });
    const fx = render(<EvCard d={{ ...d, market: false }} x={x} />);
    expect(fx.container.querySelector('.evsrc')!.textContent).toBe('Desk · seen 10:05:00 ET · synthetic feed');
    fx.unmount();
    const mk = render(<EvCard d={{ ...d, market: true }} x={x} />);
    expect(mk.container.querySelector('.evsrc')!.textContent).toBe('Desk · seen 10:05:00 ET · desk calculation');
    mk.unmount();
    const over = render(<EvCard d={{ ...d, market: true }} x={x} runSource="fixture" />);
    expect(over.container.querySelector('.evsrc')!.textContent).toBe('Desk · seen 10:05:00 ET · synthetic feed');
  });
  test('EvidenceView uses RunEvidence.run_source: honest fixture verifications still read synthetic feed', async () => {
    serve([card({ section: 'order', verification: 'broker' }), card({ section: 'exit', verification: 'ledger' })], 'fixture');
    const v = render(<EvidenceView d={{ ...d, market: true }} known={d.rank} onJump={() => {}} />);
    await waitFor(() => expect(document.querySelectorAll('.evsrc')).toHaveLength(2));
    expect([...document.querySelectorAll('.evsrc')].every((s) => s.textContent!.endsWith('· synthetic feed'))).toBe(true);
    v.unmount();
    serve([card({ section: 'order', verification: 'broker' })], 'market');
    render(<EvidenceView d={{ ...d, market: false }} known={d.rank} onJump={() => {}} />);
    await waitFor(() => expect(document.querySelector('.evsrc')?.textContent).toMatch(/broker report$/));
  });
});

describe('EvCard', () => {
  test('exact markup: glyph, type tag, badge, jump, title, body, facts, source line', () => {
    const jump = vi.fn();
    const x = card({ number: 14, type: 'News', bar: 3, title: 'KITE raises guidance', body: 'Body', facts: [['Kind', 'Release']], source_label: 'PR wire', verification: 'synthetic_issuer_release' });
    const { container } = render(<EvCard d={d} x={x} jump={jump} />);
    const art = container.querySelector('article.ev')!;
    expect(art.querySelector('.tg')!.getAttribute('style')).toBe('background: var(--blue-bg); color: var(--blue-t);');
    expect(art.querySelector('.dim')!.textContent).toBe('E-14');
    expect(art.querySelector('h4')!.textContent).toBe('KITE raises guidance');
    expect(art.querySelector('p')!.textContent).toBe('Body');
    expect(art.querySelector('dl')!.innerHTML).toBe('<dt>Kind</dt><dd>Release</dd>');
    expect(art.querySelector('.evsrc')!.textContent).toBe('PR wire · seen 10:03:10 ET · synthetic feed');
    const btn = art.querySelector<HTMLButtonElement>('button.btn.sm.ghost')!;
    expect(btn.textContent).toBe(d.label(3) + ' on chart');
    expect(btn.dataset.do).toBe('evJump');
    fireEvent.click(btn);
    expect(jump).toHaveBeenCalledWith(3);
  });
  // deviation: room-evidence-body-empty
  test('an empty body omits the <p>; no jump without the handler; untrusted text stays text', () => {
    const x = card({ body: '', title: '<img src=x onerror=alert(1)>', untrusted: true });
    const { container } = render(<EvCard d={d} x={x} />);
    expect(container.querySelector('article p')).toBeNull();
    expect(container.querySelector('button')).toBeNull();
    expect(container.querySelector('img')).toBeNull();
    expect(container.querySelector('h4')!.textContent).toBe('<img src=x onerror=alert(1)>');
  });
  test('EvidenceBehind: the cards citing the row, or nothing', () => {
    const e = d.events[0]!;
    const { container, rerender } = render(<EvidenceBehind d={d} e={e} cards={[card({ event_seqs: [e.seq] }), card({ event_seqs: [e.seq] }), card()]} />);
    expect(container.querySelector('.eyebrow')!.textContent).toBe('Evidence behind this line · 2');
    expect(container.querySelectorAll('.evgrid article.ev')).toHaveLength(2);
    expect(container.querySelector('.evgrid button')).toBeNull();
    rerender(<EvidenceBehind d={d} e={e} cards={[card()]} />);
    expect(container.innerHTML).toBe('');
  });
});

describe('EvidenceView', () => {
  test('sections in the fixed order with item counts; header is the count only; pending line while running', async () => {
    serve([card({ section: 'plan' }), card({ section: 'why' }), card({ section: 'plan' })]);
    render(<EvidenceView d={{ ...d, ended: false, symbol: 'ORLN' }} known={d.rank} onJump={() => {}} />);
    await waitFor(() => expect(document.querySelectorAll('section.evsec')).toHaveLength(2));
    expect([...document.querySelectorAll('.evsec h2')].map((h) => h.textContent)).toEqual(['Why ORLN, and why now', 'Why this size and these levels']);
    expect([...document.querySelectorAll('.evsec .evhead .pill')].map((h) => h.textContent)).toEqual(['1 item', '2 items']);
    const stat = document.querySelector('.stat b')!.textContent!;
    expect(stat).toBe('3');
    expect(stat).not.toContain(' of ');
    expect(document.querySelector('p.dim')!.textContent).toBe(
      'Still to come as the run continues: The starting point · Can it actually be traded? · Is the payoff worth the risk? · Why this strategy · What could go wrong · What happened to the order · Why the plan changed · Why it ended, and what it made.',
    );
  });
  test('a terminal run has no pending line; a jump calls onJump with the card bar', async () => {
    serve([card({ section: 'setup', bar: 0 })]);
    const onJump = vi.fn();
    render(<EvidenceView d={{ ...d, ended: true }} known={d.rank} onJump={onJump} />);
    await waitFor(() => expect(document.querySelector('[data-do="evJump"]')).not.toBeNull());
    expect(document.querySelector('p.dim')).toBeNull();
    fireEvent.click(document.querySelector('[data-do="evJump"]')!);
    expect(onJump).toHaveBeenCalledWith(0);
  });
  test('no cards: 0, every section pending, then the empty copy', async () => {
    serve([]);
    render(<EvidenceView d={{ ...d, ended: false }} known={0} onJump={() => {}} />);
    await waitFor(() => expect(document.querySelector('.empty')?.textContent).toBe('No evidence recorded yet.'));
    expect(document.querySelector('.stat b')!.textContent).toBe('0');
    expect(document.querySelector('p.dim')!.textContent!.split(' · ')).toHaveLength(10);
  });
  test('a load error shows the empty copy and a notice', async () => {
    (api as Record<string, unknown>).getRunEvidence = vi.fn(async () => {
      throw new Error('boom');
    });
    render(<EvidenceView d={d} known={d.rank} onJump={() => {}} />);
    await waitFor(() => expect(document.querySelector('.notice')).not.toBeNull());
    expect(document.querySelector('.empty')!.textContent).toBe('No evidence recorded yet.');
  });
});

describe('vendor wording on a Market run (rulings §2, §5)', () => {
  // deviation: room-evidence-source-market
  test('vendor news reads vendor-reported, never synthetic feed; no UI-composed text says issuer or confirmed', async () => {
    const neutral = (x: RoomData): RoomData => ({
      ...x,
      market: true,
      wall: true,
      events: x.events.map((e, i) => ({ ...e, title: 'Line ' + i, detail: 'Detail ' + i })),
    });
    const m = withExtras(neutral(d), { thoughts: [thought(1, 2, 1, 'Headline read'), thought(2, 3, 2, 'Spread read')] });
    const e0 = m.events[0]!;
    const cards = [1, 2, 3].map((i) =>
      card({ type: 'News', role: 1, section: 'why', verification: 'vendor_reported', source_label: 'Benzinga', title: 'Headline ' + i, body: '', facts: [['Kind', 'Vendor-reported']], event_seqs: [e0.seq] }),
    );
    serve(cards, 'market');
    const texts: string[] = [];
    const ev = render(<EvidenceView d={m} known={m.rank} onJump={() => {}} />);
    await waitFor(() => expect(document.querySelectorAll('article.ev')).toHaveLength(3));
    expect([...document.querySelectorAll('.evsrc')].every((s) => s.textContent!.endsWith('· vendor-reported'))).toBe(true);
    expect(document.body.textContent).not.toContain('synthetic feed');
    expect(document.querySelector('article.ev p')).toBeNull();
    texts.push(document.body.textContent!);
    ev.unmount();
    const st = render(<StoryView d={m} known={m.rank} callCard={null} />);
    await waitFor(() => expect(document.querySelector('.sstep .fact')?.textContent).toContain('Rests on: Headline 1'));
    texts.push(document.body.textContent!);
    st.unmount();
    texts.push(render(<EvidenceBehind d={m} e={e0} cards={cards} runSource="market" />).container.textContent!);
    texts.push(render(<ThinkCard d={m} sh={m.rank} onAllAgents={() => {}} />).container.textContent!);
    texts.push(render(<AgentPanel d={m} sh={m.rank} role={1} cards={cards} runSource="market" onAllAgents={() => {}} />).container.textContent!);
    for (const t of texts) expect(t).not.toMatch(/issuer|confirmed/i);
    expect(texts.join(' ')).toContain('vendor-reported');
  });
});
