// @vitest-environment jsdom
/** The desk on the real server's shapes (contracts/test-vectors/room.json, the real tape and event types, one dissent). */
import { describe, expect, test } from 'vitest';
import { tapeRows } from '../../room/model';
import { realSnapshot, type RealBar } from '../room/real';
import { renderDesk, withRationale } from './helpers';

type Prepare = NonNullable<Parameters<typeof renderDesk>[1]>;
const real =
  (bar: RealBar, seen?: (s: any) => void): Prepare =>
  (m) =>
    void m.override('getRunSnapshot', (served: any) => {
      const s = withRationale(realSnapshot(bar, served));
      seen?.(s);
      return s;
    });

const watchCells = () => [...document.querySelectorAll('.deskq .crewcell')];

describe('desk on real shapes', () => {
  test('bar 10: the Why card lists the rationale rows of the real tape, in order', async () => {
    let s: any;
    await renderDesk('desk', real(10, (x) => (s = x)));
    const rows = tapeRows(s);
    const expected = s.rationale_seqs.map((q: number) => rows.find((r) => r.seq === q)!.title + '.');
    expect(expected.length).toBeGreaterThan(0);
    expect([...document.querySelectorAll('.qitem .feedmini p b')].map((b) => b.textContent)).toEqual(expected);
  });

  test('bar 20: the watch card names each role with its state word or its last title on the real tape', async () => {
    let s: any;
    await renderDesk('desk', real(20, (x) => (s = x)));
    const rows = tapeRows(s).filter((r) => r.bar <= s.clock.bar);
    const cells = watchCells();
    expect(cells).toHaveLength(9);
    cells.forEach((cell, i) => {
      const state = s.crew?.find((c: any) => c.role === i)?.state ?? 'idle';
      const last = rows.filter((r) => r.role === i).at(-1);
      const small = cell.querySelector('small')!.textContent;
      if (state === 'think' || state === 'tool' || !last) expect(small).not.toBe('');
      else expect(small).toBe(last.title);
    });
  });
});
