// @vitest-environment jsdom
/** "Why the crew wants this trade" reads only `RunSnapshot.rationale_seqs` (rulings §3): no title matching. */
import { describe, expect, test } from 'vitest';
import { tapeRows } from '../../room/model';
import { renderDesk, withRationale } from './helpers';

const whyCard = () => document.querySelector('.qitem > section.card:not(.callcard)')!;
const titles = () => [...whyCard().querySelectorAll('.feedmini p b')].map((b) => b.textContent);

describe('the Why card', () => {
  // deviation: desk-rationale
  test('rows follow rationale_seqs, in that order', async () => {
    let expected: string[] = [];
    await renderDesk('desk', (m) =>
      m.override('getRunSnapshot', (b: any) => {
        const s = withRationale(b);
        const seqs = [...s.rationale_seqs].reverse();
        const rows = tapeRows(s);
        expected = seqs.map((q: number) => rows.find((r) => r.seq === q)!.title + '.');
        return { ...s, rationale_seqs: seqs };
      }),
    );
    expect(expected).toHaveLength(4);
    expect(titles()).toEqual(expected);
  });

  test('a subset is shown as listed', async () => {
    await renderDesk('desk', (m) =>
      m.override('getRunSnapshot', (b: any) => {
        const s = withRationale(b);
        return { ...s, rationale_seqs: s.rationale_seqs.slice(2, 3) };
      }),
    );
    expect(titles()).toEqual(['Downside estimated.']);
  });

  // deviation: desk-rationale
  // deviation: desk-subtitle-strategy
  test('an empty rationale_seqs renders the empty line, even when the tape carries the four mock titles', async () => {
    await renderDesk('desk', (m) => m.override('getRunSnapshot', (b: any) => ({ ...b, rationale_seqs: [] })));
    expect(whyCard().querySelectorAll('.feedmini')).toHaveLength(0);
    expect(whyCard().querySelector('.empty')!.textContent).toBe("The crew's reasons are not in the record yet.");
    // the head stays
    expect(whyCard().querySelector('h2')!.textContent).toBe('Why the crew wants this trade');
    expect(whyCard().querySelector('small')!.textContent).toBe('R-1042 · KITE · Event continuation v5');
  });
});
