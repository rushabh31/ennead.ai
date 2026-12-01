/**
 * Decimal-string helpers for the plan grid (C §4). Prices stay strings: these only compare and rank them, using
 * scaled BigInts. There is no float maths and no money arithmetic here (a loss, reward or ratio is always the
 * server's string).
 */

const DECIMAL = /^[-+]?\d+(\.\d+)?$/;

/** true for "49.6", "49.60", "-0.05"; false for "", "1e3", "49.", ".5", "abc" */
export function isDecimalString(s: string): boolean {
  return typeof s === 'string' && DECIMAL.test(s.trim());
}

interface Scaled {
  units: bigint;
  scale: number;
}

function scaled(s: string): Scaled {
  const t = s.trim();
  if (!DECIMAL.test(t)) throw new Error('not a decimal string: ' + s);
  const neg = t.startsWith('-');
  const body = t.replace(/^[-+]/, '');
  const [int, frac = ''] = body.split('.');
  const units = BigInt(int! + frac);
  return { units: neg ? -units : units, scale: frac.length };
}

/** both values in one scale (at least 12 places, so differences from separate calls rank against each other) */
function aligned(a: string, b: string): [bigint, bigint] {
  const x = scaled(a);
  const y = scaled(b);
  const scale = Math.max(x.scale, y.scale, 12);
  const up = (v: Scaled) => v.units * 10n ** BigInt(scale - v.scale);
  return [up(x), up(y)];
}

/** "49.6" equals "49.60" */
export function sameDecimal(a: string, b: string): boolean {
  return compareDecimal(a, b) === 0;
}

export function compareDecimal(a: string, b: string): -1 | 0 | 1 {
  const [x, y] = aligned(a, b);
  return x < y ? -1 : x > y ? 1 : 0;
}

/** |a − b| in a common scale: for ranking nearness only, never shown */
export function absDiffScaled(a: string, b: string): bigint {
  const [x, y] = aligned(a, b);
  return x > y ? x - y : y - x;
}
