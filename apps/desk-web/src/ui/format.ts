/** Ports of the prototype formatting helpers (docs/requirements/ui-reference/app.js). Frozen. */

const ENTITIES: Record<string, string> = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };

/** HTML escaping. React escapes text itself; use only when building markup strings (SVG, innerHTML). */
export const esc = (x: unknown): string => String(x ?? '').replace(/[&<>"']/g, (c) => ENTITIES[c]!);

const USD = new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD' });

/**
 * USD display of a contract Decimal string (or a number already held by legacy screens). Strings go
 * to Intl untouched, so there is no float round trip. Never add or subtract money in JS.
 */
export const money = (x: string): string => USD.format(x as `${number}`);

/** Alias of `money` that states the intent: the argument is a contract Decimal string. */
export const moneyStr = (d: string): string => USD.format(d as `${number}`);

const isNegative = (d: string): boolean => d.trim().startsWith('-') || d.trim().startsWith('\u2212');
const magnitude = (d: string): string => d.trim().replace(/^[-\u2212+]/, '');

/** Signed money for a Decimal string: "+$1.20" / "\u2212$1.20" (zero is "+$0.00"). Display only. */
export const smoney = (d: string): string => {
  const m = magnitude(d);
  const zero = /^0*\.?0*$/.test(m);
  return (isNegative(d) && !zero ? '\u2212' : '+') + USD.format(m as `${number}`);
};

/** Prototype `dt` (it read the zone from state; pass the preference time zone). */
export const dt = (v: string | number | Date, timeZone = 'UTC'): string =>
  new Date(v).toLocaleString('en-US', {
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
    timeZone,
  });

export const clockAt = (bar: number): string => '10:' + String(bar).padStart(2, '0');

export const nonce = (): string =>
  globalThis.crypto?.randomUUID?.() || String(Date.now()) + '-' + String(Math.random()).slice(2);
