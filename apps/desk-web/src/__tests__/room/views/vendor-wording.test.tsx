/**
 * Rulings §5: no UI-composed string may call vendor news an issuer release or confirmed. Slice D's own views are
 * checked in evidence.test.tsx; this file extends the check, read-only, to E's Ask answer ("Show me the news behind
 * this") and B's Desk.
 */
import { render } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import { answerFor } from '../../../shell/ask/answer';
import type { AskData } from '../../../shell/ask/data';
import { sourceLine } from '../../../room/views/copy';
import { card } from './fixtures';

describe('Ask (owner E): "Show me the news behind this" on a Market run', () => {
  test('vendor news reads vendor-reported; nothing UI-composed says issuer or confirmed', () => {
    const cards = [1, 2].map((i) =>
      card({ section: 'why', type: 'News', verification: 'vendor_reported', source_label: 'Benzinga', title: 'Headline ' + i, body: '' }),
    );
    const data: AskData = {
      env: 'paper',
      run: { run_id: 'r', display_id: 'R-2001', status: 'Review ready', symbol: 'ORLN', run_source: 'market' },
      pending: true,
      evidence: { run_id: 'r', run_source: 'market', as_of_bar: 10, independent_events: 2, cards },
      sourceLines: cards.map((c) => sourceLine(c, 'market')),
    };
    const a = answerFor({ kind: 'news' } as Parameters<typeof answerFor>[0], data);
    const text = render(<>{a.body}</>).container.textContent!;
    expect(text).toContain('vendor-reported');
    expect(text).not.toMatch(/issuer|confirmed/i);
    expect(text).not.toContain('synthetic feed');
  });
});

describe('Desk (owner B)', () => {
  test.todo(
    'queue and "What the crew is watching" on a Market run say nothing about "issuer" or "confirmed": blocked until B\'s Desk renders a Market run from the mock server (screens/desk/** is in progress in this wave)',
  );
});
