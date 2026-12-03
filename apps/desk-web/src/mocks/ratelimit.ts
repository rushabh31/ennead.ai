/**
 * The mock server's copy of desk-api's per-tenant rate limit (services/desk-api/src/ratelimit.rs): the same budgets,
 * the same exempt risk-reducing calls, 429 RATE_LIMITED with Retry-After on every refusal. A vitest
 * (`data/ratelimit-mirror.test.ts`) reads the Rust file and fails when the two drift apart.
 *
 * The real server keeps one bucket per tenant across every page load; the mock keeps one per mock world (a page load
 * starts a fresh one), so a suite that wants to catch an app that is too chatty walks screens within one page.
 */

/** Requests a tenant may make per minute, reads and writes together (the ceiling). */
export const PER_MINUTE = 300;
/** Of the ceiling: what a person's writes may use; reads can never take it. */
export const WRITES_PER_MINUTE = 60;
/** Of the ceiling: what reads (GET, HEAD) may use. */
export const READS_PER_MINUTE = PER_MINUTE - WRITES_PER_MINUTE;

/** Calls never held back: only commands that reduce risk (exact method POST and path shape, `*` = one segment). */
export const EXEMPT = [
  '/v1/decisions/*/decline',
  '/v1/accounts/*/pause',
  '/v1/accounts/*/orders/cancel-working',
  '/v1/accounts/*/flatten',
  '/v1/accounts/*/flatten/preview',
  '/v1/orders/*/cancel',
  '/v1/mandates/*/pause',
  '/v1/live-access/revoke',
  '/v1/strategy-versions/*/withdraw',
  '/v1/calibrations/*/revoke',
] as const;

const shapeMatches = (shape: string, path: string): boolean => {
  const a = shape.split('/');
  const b = path.split('/');
  return a.length === b.length && a.every((x, i) => (x === '*' ? b[i] !== '' : x === b[i]));
};

/** A mandate's pause path serves both pause (exempt) and resume (`{"paused": false}`, charged like any write). */
export const isMandateResume = (method: string, path: string, body?: unknown): boolean =>
  method === 'POST' &&
  shapeMatches('/v1/mandates/*/pause', path) &&
  (body as { paused?: unknown } | undefined)?.paused === false;

export const reducesRisk = (method: string, path: string, body?: unknown): boolean =>
  method === 'POST' && !isMandateResume(method, path, body) && EXEMPT.some((shape) => shapeMatches(shape, path));

class Bucket {
  private tokens: number;
  private at: number;
  constructor(
    private readonly size: number,
    now: number,
  ) {
    this.tokens = size;
    this.at = now;
  }
  private refill(now: number) {
    this.tokens = Math.min(this.size, this.tokens + (Math.max(0, now - this.at) / 60_000) * this.size);
    this.at = now;
  }
  /** seconds until a token is available (0 when one is) */
  wait(now: number): number {
    this.refill(now);
    return this.tokens >= 1 ? 0 : Math.max(1, Math.ceil(((1 - this.tokens) * 60) / this.size));
  }
  take() {
    this.tokens -= 1;
  }
}

/** A tenant's buckets. `check` answers the Retry-After in seconds, or 0 and takes the token. */
export function createLimiter(now: () => number = Date.now) {
  const reads = new Bucket(READS_PER_MINUTE, now());
  const writes = new Bucket(WRITES_PER_MINUTE, now());
  return {
    check(method: string, path: string, body?: unknown): number {
      if (!path.startsWith('/v1/') || reducesRisk(method, path, body)) return 0;
      const bucket = method === 'GET' || method === 'HEAD' ? reads : writes;
      const wait = bucket.wait(now());
      if (wait === 0) bucket.take();
      return wait;
    },
  };
}
