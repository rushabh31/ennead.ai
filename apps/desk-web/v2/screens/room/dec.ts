/**
 * Exact decimal parsing and display for prices shown in the room. The room does no account
 * economics: money figures come from the server. This is only for market-price differences.
 */
export type Dec = bigint;
const ONE = 1_000_000n;

export function parseDec(text: string | null | undefined): Dec | null {
  if (text === null || text === undefined) return null;
  const m = /^(-?)(\d+)(?:\.(\d+))?$/.exec(String(text).trim());
  if (!m) return null;
  const value = BigInt(m[2]!) * ONE + BigInt((m[3] ?? '').padEnd(6, '0').slice(0, 6));
  return m[1] ? -value : value;
}

/** Two decimal places, half-even, with a leading minus when negative. */
export function fmt2(a: Dec): string {
  const negative = a < 0n;
  const x = negative ? -a : a;
  let cents = x / 10_000n;
  const twice = (x % 10_000n) * 2n;
  if (twice > 10_000n || (twice === 10_000n && cents % 2n === 1n)) cents += 1n;
  const text = `${cents / 100n}.${String(cents % 100n).padStart(2, '0')}`;
  return negative && cents > 0n ? `-${text}` : text;
}
