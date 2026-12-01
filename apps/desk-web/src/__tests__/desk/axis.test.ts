/** The equity axis is built in integer cents from the server's decimal strings (no float money). */
import { describe, expect, test } from 'vitest';
import { centsOf, equityAxis } from '../../screens/desk/data';

describe('centsOf', () => {
  test('decimal strings to integer cents', () => {
    expect(centsOf('2050.00')).toBe(205000n);
    expect(centsOf('2,050.5')).toBe(205050n);
    expect(centsOf('-3.10')).toBe(-310n);
    expect(centsOf('7')).toBe(700n);
  });
});

describe('equityAxis', () => {
  test('bounds on $250 steps, four ticks in thousands to 2 dp, as the mock prints them', () => {
    const a = equityAxis(['2010.40', '2099.99', '2050.00']);
    expect([a.min, a.max]).toEqual([2000, 2250]);
    // 2000, 2083.33…, 2166.66…, 2250 → the mock's (v/1000).toFixed(2)
    expect(a.labels).toEqual(['2.00k', '2.08k', '2.17k', '2.25k']);
  });

  test('values on a $250 boundary stay on it', () => {
    const a = equityAxis(['2000.00', '2500.00']);
    expect([a.min, a.max]).toEqual([2000, 2500]);
    expect(a.labels).toEqual(['2.00k', '2.17k', '2.33k', '2.50k']);
  });

  test('a large balance is exact (no float rounding)', () => {
    const a = equityAxis(['90071992547409.91', '90071992547410.01']);
    expect(a.labels[0]).toBe('90071992547.25k');
    expect(a.labels[3]).toBe('90071992547.50k');
  });

  test('the labels match the reference formula on ordinary values', () => {
    for (const pts of [['1999.99', '2600.01'], ['2050.00', '2051.00'], ['512.10', '1730.55']]) {
      const a = equityAxis(pts);
      const ref = [0, 1, 2, 3].map((k) => ((a.min + ((a.max - a.min) * k) / 3) / 1000).toFixed(2) + 'k');
      expect(a.labels).toEqual(ref);
    }
  });
});
