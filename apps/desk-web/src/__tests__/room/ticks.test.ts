import { describe, expect, test } from 'vitest';
import { absDiffScaled, compareDecimal, isDecimalString, sameDecimal } from '../../room/ticks';

const sources = import.meta.glob(['../../room/ticks.ts', '../../room/negotiation.ts', '../../room/CallCard.tsx', '../../room/DragHandle.tsx'], {
  query: '?raw',
  import: 'default',
  eager: true,
}) as Record<string, string>;

describe('decimal-string ticks', () => {
  test('sameDecimal ignores trailing zeros', () => {
    expect(sameDecimal('49.6', '49.60')).toBe(true);
    expect(sameDecimal('49.60', '49.65')).toBe(false);
    expect(sameDecimal('-0.10', '-0.1')).toBe(true);
  });
  test('compareDecimal orders across scales', () => {
    expect(compareDecimal('49.5', '49.45')).toBe(1);
    expect(compareDecimal('49.45', '49.5')).toBe(-1);
    expect(compareDecimal('51.10', '51.1')).toBe(0);
    expect(compareDecimal('-1.5', '1')).toBe(-1);
  });
  test('absDiffScaled ranks nearness in one scale', () => {
    expect(absDiffScaled('49.62', '49.60') < absDiffScaled('49.62', '49.65')).toBe(true);
    expect(absDiffScaled('49.625', '49.60')).toBe(absDiffScaled('49.625', '49.65'));
  });
  test('isDecimalString', () => {
    for (const ok of ['49.6', '49', '-0.05', '+1.00']) expect(isDecimalString(ok)).toBe(true);
    for (const bad of ['', 'abc', '1e3', '49.', '.5', '$49.60', '49,60']) expect(isDecimalString(bad)).toBe(false);
  });
  test('no float maths on money in the plan sources', () => {
    expect(Object.keys(sources)).toHaveLength(4);
    for (const [file, src] of Object.entries(sources)) {
      expect(src, file).not.toMatch(/parseFloat|toFixed\(/);
    }
    // the resolver and the ticks never turn a price into a number
    expect(sources['../../room/ticks.ts']).not.toMatch(/Number\(/);
    const neg = sources['../../room/negotiation.ts']!;
    const resolver = neg.slice(neg.indexOf('export function resolveGridPrice'), neg.indexOf('// ---- negotiation snapshot'));
    expect(resolver.length).toBeGreaterThan(100);
    expect(resolver).not.toMatch(/Number\(|parseFloat/);
  });
});
