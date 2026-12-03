// @vitest-environment jsdom
/** Deviation watch-eligible-only: on a real desk "Next triggers" lists only the candidates the crew watches. */
import { describe, expect, test } from 'vitest';
import { copy } from '../../copy';
import { makeReal } from '../../mocks/handlers/discovery';
import { renderDesk } from './helpers';

const watchCard = () =>
  [...document.querySelectorAll('section.card')].find((c) => c.querySelector('h2')?.textContent === 'What the crew is watching')!;
const rows = () => [...watchCard().querySelectorAll('.pad .row')].map((r) => r.textContent ?? '');

describe('Watch card on a real desk: next triggers', () => {
  test('lists the eligible candidates, not the skipped ones', async () => {
    await renderDesk('desk', makeReal);
    expect(rows().map((t) => t.split(' ')[0])).toEqual(['AAPL', 'MSFT']);
  });

  test('when nothing is eligible it says so', async () => {
    await renderDesk('desk', (mock) => {
      makeReal(mock);
      mock.override('getLatestOpportunities', (b: any) => ({ ...b, items: b.items.map((i: any) => ({ ...i, state: 'Skipped' })) }));
    });
    expect(rows()).toEqual([]);
    expect(watchCard().textContent).toContain(copy.deskStatus.watchNone);
  });

  test('the demo desk keeps the reference list, skipped rows included', async () => {
    await renderDesk();
    expect(rows().some((t) => t.includes('VLTA'))).toBe(true);
  });
});
