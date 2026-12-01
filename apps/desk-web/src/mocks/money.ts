/**
 * Exact decimal helper of the MOCK SERVER (never used by the app): money is integer cents, so no
 * float ever carries a price, quantity or balance. Strings in, strings out.
 */
export type Cents = number;

/** "50.05" | "-24.8" | 50 -> 5005 | -2480 | 5000. Rejects anything with more than two decimals. */
export function toCents(value: string | number): Cents {
  const s = String(value).trim().replace('−', '-');
  const m = /^([+-])?(\d+)(?:\.(\d{1,2}))?$/.exec(s);
  if (!m) throw new Error('not a 2 dp decimal: ' + s);
  const c = Number(m[2]) * 100 + Number((m[3] ?? '').padEnd(2, '0'));
  return m[1] === '-' ? -c : c;
}

/** 5005 -> "50.05", -2480 -> "-24.80" (no grouping: wire format). */
export function fmt(cents: Cents): string {
  const a = Math.abs(cents);
  return (cents < 0 ? '-' : '') + Math.floor(a / 100) + '.' + String(a % 100).padStart(2, '0');
}

/** Wire format of a nullable amount. */
export const fmtOrNull = (cents: Cents | null): string | null => (cents === null ? null : fmt(cents));

/** Integer division, half to even (exact: integer quotient and remainder, no float division). */
export function divRound(n: number, d: number): number {
  const a = Math.abs(n);
  const b = Math.abs(d);
  const rem = a % b;
  let q = (a - rem) / b;
  if (2 * rem > b || (2 * rem === b && q % 2 === 1)) q += 1;
  return n < 0 !== d < 0 ? -q : q;
}

/** n / d as a percentage with 2 dp ("0.45", "-1.20"), exact on integer cents. */
export const pctStr = (n: Cents, d: Cents): string => fmt(divRound(n * 10_000, d));

/** "$2,003.00" for prose inside event text. */
export function usd(cents: Cents): string {
  const a = Math.abs(cents);
  const whole = Math.floor(a / 100)
    .toString()
    .replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  return (cents < 0 ? '-$' : '$') + whole + '.' + String(a % 100).padStart(2, '0');
}

/** Sums cents. */
export const sum = (values: Cents[]): Cents => values.reduce((n, v) => n + v, 0);
