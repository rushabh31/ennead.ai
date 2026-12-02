/** The mock's rate limit (src/mocks/ratelimit.ts) must match desk-api's (services/desk-api/src/ratelimit.rs). */
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { createLimiter, EXEMPT, PER_MINUTE, READS_PER_MINUTE, reducesRisk, WRITES_PER_MINUTE } from '../../mocks/ratelimit';

const rust = readFileSync(resolve(__dirname, '../../../../../services/desk-api/src/ratelimit.rs'), 'utf8');
const constant = (name: string): string => {
  const m = new RegExp(`pub const ${name}: u32 = ([^;]+);`).exec(rust);
  if (!m) throw new Error('no ' + name + ' in ratelimit.rs');
  return m[1]!.trim();
};

describe('mock rate limit mirrors desk-api', () => {
  it('has the same budgets', () => {
    expect(Number(constant('PER_MINUTE'))).toBe(PER_MINUTE);
    expect(Number(constant('WRITES_PER_MINUTE'))).toBe(WRITES_PER_MINUTE);
    expect(constant('READS_PER_MINUTE')).toBe('PER_MINUTE - WRITES_PER_MINUTE');
    expect(READS_PER_MINUTE + WRITES_PER_MINUTE).toBe(PER_MINUTE);
  });

  it('exempts the same risk-reducing calls', () => {
    const block = /const EXEMPT: \[&str; \d+\] = \[([\s\S]*?)\];/.exec(rust)![1]!;
    const shapes = [...block.matchAll(/"([^"]+)"/g)].map((m) => m[1]);
    expect(shapes).toEqual([...EXEMPT]);
    expect(reducesRisk('POST', '/v1/accounts/a/pause')).toBe(true);
    expect(reducesRisk('GET', '/v1/accounts/a/pause')).toBe(false);
    expect(reducesRisk('POST', '/v1/decisions/d/approve')).toBe(false);
  });

  it('charges a mandate resume against the write budget; a pause stays exempt', () => {
    expect(reducesRisk('POST', '/v1/mandates/m/pause', { paused: true })).toBe(true);
    expect(reducesRisk('POST', '/v1/mandates/m/pause')).toBe(true);
    expect(reducesRisk('POST', '/v1/mandates/m/pause', { paused: false })).toBe(false);
    const limiter = createLimiter(() => 0);
    for (let i = 0; i < WRITES_PER_MINUTE; i++) expect(limiter.check('POST', '/v1/mandates/m/pause', { paused: false })).toBe(0);
    expect(limiter.check('POST', '/v1/mandates/m/pause', { paused: false })).toBeGreaterThan(0);
    expect(limiter.check('POST', '/v1/mandates/m/pause', { paused: true })).toBe(0);
    expect(rust).toContain('pub fn charge_write');
  });

  it('reads cannot use up the writes budget, and every refusal says when to come back', () => {
    let now = 0;
    const limiter = createLimiter(() => now);
    for (let i = 0; i < READS_PER_MINUTE; i++) expect(limiter.check('GET', '/v1/accounts/a/summary')).toBe(0);
    expect(limiter.check('GET', '/v1/accounts/a/summary')).toBeGreaterThan(0);
    // a person's write still goes through, and a risk-reducing call is never held back
    expect(limiter.check('POST', '/v1/decisions/d/approve')).toBe(0);
    expect(limiter.check('POST', '/v1/accounts/a/flatten')).toBe(0);
    now += 1000;
    expect(limiter.check('GET', '/v1/accounts/a/summary')).toBe(0);
  });
});
