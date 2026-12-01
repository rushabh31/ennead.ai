// @vitest-environment jsdom
/** Rulings §5: no UI-composed Ask text says "issuer" or "confirmed" about vendor news; fixture runs keep the mock copy. */
import { render } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import { answerFor } from '../../shell/ask/answer';
import { AskEntryView } from '../../shell/ask/AskDialog';
import { askSourceLine, type AskData } from '../../shell/ask/data';
import { routeAsk } from '../../shell/ask/router';
import { CTX, DISSENT_V1, RISK_NOW, RUN, base, card } from './ask-fixtures';

const textOf = (q: string, d: AskData) => {
  const { container, unmount } = render(<AskEntryView e={{ id: 1, a: answerFor(routeAsk(q, CTX), d) }} run={() => {}} />);
  const t = container.textContent ?? '';
  unmount();
  return t;
};

/** a Market run: News cards are vendor_reported, with neutral source names and headlines */
function market(): AskData {
  const cards = [
    card({ ref: 'N-1', title: 'KITE raises outlook', source_label: 'Benzinga', verification: 'vendor_reported' }),
    card({ ref: 'N-2', title: 'Kite renews contract', source_label: 'Benzinga', verification: 'vendor_reported' }),
  ];
  return base({
    run: { ...RUN, run_source: 'market' },
    evidence: { run_id: RUN.run_id, run_source: 'market', as_of_bar: 3, independent_events: 2, cards },
    sourceLines: cards.map((c) => c.source_label + ' · vendor-reported'),
    extras: { rationale: 'Spread and volume cleared every gate.', chosen: { name: 'Event continuation v6', strategy_version: 'event-continuation@6', score_bp: '12.0' }, runner_up: null },
    dissents: [{ ...DISSENT_V1, claim: 'a stop can fill below its trigger.', answer: null }],
    risk: { risk_now: RISK_NOW, point: null, cash_reservation: null, entryWorking: false },
  });
}

describe('Ask vendor wording', () => {
  test.each(['Show me the news behind this', 'Why this strategy?', 'What did the Challenger say?', 'What is my worst case right now?', 'help me', 'li'])(
    'Market run: %s says neither issuer nor confirmed',
    (q) => {
      const t = textOf(q, market());
      expect(t).not.toMatch(/issuer/i);
      expect(t).not.toMatch(/confirmed/i);
    },
  );

  // deviation shell-ask-market-news
  test('Market news intro', () => {
    expect(textOf('news', market())).toContain('The trade rests on two vendor-reported news items:');
    expect(textOf('news', market())).toContain('Benzinga · vendor-reported · 09:58:12 ET');
  });

  test('a fixture run keeps the mock intro', () => {
    const d = base({
      evidence: { run_id: RUN.run_id, run_source: 'fixture', as_of_bar: 10, independent_events: 1, cards: [card({ title: 'A' }), card({ ref: 'b', title: 'B' }), card({ ref: 'c', title: 'C' })] },
    });
    expect(textOf('news', d)).toContain('The trade rests on one issuer release, seen three times:');
  });

  // deviation shell-ask-news-source: the source name plus D's suffix, never "original release"
  test('the news source line', () => {
    // rulings §18: every card of a fixture run reads "synthetic feed"
    expect(askSourceLine({ source_label: 'Issuer newsroom', verification: 'synthetic_issuer_release' }, 'fixture')).toBe('Issuer newsroom · synthetic feed');
    expect(askSourceLine({ source_label: 'News analyst', verification: 'computed' }, 'fixture')).toBe('News analyst · synthetic feed');
    // a Market run maps the card's own verification (rulings §2)
    expect(askSourceLine({ source_label: 'Benzinga', verification: 'vendor_reported' }, 'market')).toBe('Benzinga · vendor-reported');
    expect(askSourceLine({ source_label: 'Desk', verification: 'computed' }, 'market')).toBe('Desk · desk calculation');
    expect(askSourceLine({ source_label: 'Desk', verification: 'something_new' as never }, 'market')).toBe('Desk · unverified');
  });

  test('the loader passes the run source to the source line', async () => {
    const { loadAskData } = await import('../../shell/ask/data');
    const ev = market().evidence!;
    const calls: unknown[][] = [];
    const deps = {
      env: 'paper',
      accountId: 'acc',
      run: RUN,
      snapshot: async () => ({ run: { status: 'Open' }, instrument: { symbol: 'KITE' }, decision: null, clock: { bar: 3 } }),
      evidence: async () => ev,
      sourceLine: (...args: unknown[]) => (calls.push(args), 'x'),
    } as never;
    await loadAskData({ kind: 'news' }, deps);
    expect(calls.map((c) => c[1])).toEqual(['market', 'market']);
  });
});
