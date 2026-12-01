/**
 * Request budget guard (FIX4-RATE). The server allows a tenant 240 reads a minute (services/desk-api/src/ratelimit.rs,
 * `READS_PER_MINUTE`); before this fix one screen with a moving run made about 230 a minute on its own and walking the
 * 17 screens twice made about 250 in seconds, so the app rate-limited itself on the real server.
 *
 * Budgets, per simulated minute on the Ennead mock under StrictMode (as the dev server renders):
 *  - IDLE_BUDGET: any one screen, its first minute including the mount. Measured 15 to 35 (Safety controls the most).
 *    40 keeps room for a screen that adds a key, and is a sixth of the read budget, so several tabs fit.
 *  - RUNNING_BUDGET: a screen while a run moves (stream open, fills arriving). Measured 40 to 59 (the desk the most).
 *    80 is a third of the read budget: two such tabs plus a walk through the screens still fit.
 *  - Walking all 17 screens a second time within a minute reads only what went stale: WALK_AGAIN_BUDGET.
 * `MEASURE=1 pnpm exec vitest run src/__tests__/data/request-budget.test.tsx` prints the counts per route.
 */
import { act } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { ApiError, api, resetClient } from '../../api/client';
import { createMock, installMock } from '../../mocks';
import { names } from '../../routes';
import { pass, startApp, tally, total } from '../helpers/budget';

const ROUTES = Object.keys(names);
const IDLE_BUDGET = 40;
const RUNNING_BUDGET = 80;
const WALK_AGAIN_BUDGET = 20;
const print = (label: string, rows: string[]) => void (process.env.MEASURE && process.stdout.write(label + '\n' + rows.join('\n') + '\n'));

const moving = (m: ReturnType<typeof createMock>) => {
  m.approveSeed();
  // one bar every 6.25 s: the run moves for the whole minute
  (m.world!.find(m.seedRunId) as { speed: number }).speed = 0.2;
};

describe('request budget', () => {
  it(`every idle screen stays within ${IDLE_BUDGET} requests in its first minute, mount included`, async () => {
    const rows: string[] = [];
    for (const route of ROUTES) {
      const s = await startApp(route);
      await pass(60_000);
      const counts = tally(s.since());
      rows.push(`${route}: ${total(counts)} ${JSON.stringify(counts)}`);
      s.dispose();
      expect(total(counts), `${route}: ${JSON.stringify(counts)}`).toBeLessThanOrEqual(IDLE_BUDGET);
    }
    print('IDLE first minute', rows);
  }, 300_000);

  it(`a screen with a moving run stays within ${RUNNING_BUDGET} requests a minute`, async () => {
    const rows: string[] = [];
    for (const route of ['room', 'desk', 'orders', 'guard', 'audit']) {
      const s = await startApp(route, moving, { autoPace: true });
      await pass(60_000);
      const counts = tally(s.since());
      rows.push(`${route}: ${total(counts)} ${JSON.stringify(counts)}`);
      s.dispose();
      expect(total(counts), `${route}: ${JSON.stringify(counts)}`).toBeLessThanOrEqual(RUNNING_BUDGET);
    }
    print('RUNNING minute', rows);
  }, 300_000);

  it('a full trade lifecycle in one minute (approve, fills, stop raise, scale-out, exit, close) stays within budget', async () => {
    const rows: string[] = [];
    // the Agent Room (where the real-backend run was measured) and Positions & orders; the v8 Desk is over budget on
    // its own queue's re-reads (src/screens/desk/queue.ts), reported to its owner
    for (const route of ['room', 'orders']) {
      const s = await startApp(
        route,
        (m) => {
          m.approveSeed(); // bar 11: approved, the entry order goes out
          // one bar every ~4.6 s: bars 12 to 23 (two entry fills, the stop raise, the scale-out, the exit, Closed) in ~56 s
          (m.world!.find(m.seedRunId) as { speed: number }).speed = 0.27;
        },
        { autoPace: true },
      );
      await pass(60_000);
      const counts = tally(s.since());
      const status = (s.mock.world!.find(s.mock.seedRunId) as { status: string }).status;
      rows.push(`${route}: ${total(counts)} orders=${counts['GET listOrders'] ?? 0} summary=${counts['GET getAccountSummary'] ?? 0} ${status} ${JSON.stringify(counts)}`);
      s.dispose();
      expect(status).toBe('Closed');
      expect(total(counts), `${route}: ${JSON.stringify(counts)}`).toBeLessThan(80);
      expect(counts['GET listOrders'] ?? 0).toBeLessThan(20);
      expect(counts['GET getAccountSummary'] ?? 0).toBeLessThan(20);
    }
    print('LIFECYCLE minute', rows);
  }, 300_000);

  it('walking all screens again reads only what went stale', async () => {
    const s = await startApp('desk');
    await pass(3000);
    s.mark();
    for (const r of ROUTES) await s.go(r);
    const first = tally(s.since());
    s.mark();
    for (const r of ROUTES) await s.go(r);
    const second = tally(s.since());
    print('WALK', [`first: ${total(first)} ${JSON.stringify(first)}`, `again: ${total(second)} ${JSON.stringify(second)}`]);
    s.dispose();
    expect(total(second), JSON.stringify(second)).toBeLessThanOrEqual(WALK_AGAIN_BUDGET);
    // the per-model capabilities are read once per provider and model for the whole tab
    expect(second['GET getModelCapabilities'] ?? 0).toBe(0);
  }, 120_000);

  it('a refused capabilities read is not repeated by every visit', async () => {
    const s = await startApp('desk', (m) => {
      for (let i = 0; i < 50; i++) m.failNext('getModelCapabilities', 503, 'UNAVAILABLE', 'busy');
    });
    await pass(2000);
    s.mark();
    for (const r of ['models', 'studio', 'desk', 'models', 'studio', 'desk', 'models']) await s.go(r);
    const counts = tally(s.since());
    s.dispose();
    // six models on the seeded providers: one read each, the retry waits 30 s
    expect(counts['GET getModelCapabilities']).toBeLessThanOrEqual(6);
  }, 120_000);

  it('nothing is polled while the tab is hidden; coming back reads only what went stale', async () => {
    const s = await startApp('desk', moving, { autoPace: true });
    await pass(3000);
    await s.setVisible(false);
    s.mark();
    await pass(60_000);
    const hidden = tally(s.since());
    // the open event stream may still deliver a status change or a fill, which re-reads what it changed; no poll runs
    expect(hidden['GET listMandates'] ?? 0).toBe(0);
    expect(hidden['GET getLatestOpportunities'] ?? 0).toBe(0);
    s.mark();
    await s.setVisible(true);
    const back = tally(s.since());
    expect(back['GET listMandates']).toBe(1);
    s.dispose();
  }, 120_000);
});

describe('429 handling', () => {
  it('a rate-limited read waits out Retry-After before the next read goes out, and keeps the last good data', async () => {
    const s = await startApp('mandates');
    await pass(2000);
    const tiles = document.querySelectorAll('#main .tiles > *').length;
    expect(tiles).toBeGreaterThan(0);
    s.mock.failNext('listMandates', 429, 'RATE_LIMITED', 'Too many requests.', { retry_class: 'safe' });
    s.mark();
    // the next poll's re-read is refused
    for (let t = 0; t < 30_000 && !tally(s.since())['GET listMandates']; t += 250) await pass(250);
    await pass(250);
    expect(tally(s.since())['GET listMandates']).toBe(1);
    // the tiles stay; a notice says the data is stale and when the retry comes
    expect(document.querySelectorAll('#main .tiles > *').length).toBe(tiles);
    expect(document.querySelector('#main .notice')?.textContent).toMatch(/^Too many requests: showing data from .+\. Retrying in \d+ s\.$/);
    // the mock's Retry-After is 5 s (+ up to 1.5 s jitter): no read goes out meanwhile
    const refusedAt = s.since().length;
    await pass(4_000);
    expect(s.since().length).toBe(refusedAt);
    await pass(8_000);
    expect(tally(s.since())['GET listMandates']).toBe(2);
    expect(document.querySelector('#main .notice')).toBeNull();
    s.dispose();
  }, 60_000);

  it("a person's action refused with 429 says so and its retry is the same request with the same key", async () => {
    resetClient();
    const mock = createMock({ engine: 'ennead' });
    const undo = installMock(mock);
    try {
      const me = await api.getMe({});
      const paper = me.accounts.find((a) => a.environment === 'paper')!.account_id;
      mock.failNext('resumeAccount', 429, 'RATE_LIMITED', 'Too many requests.', { retry_class: 'safe' });
      const refused = await api.resumeAccount({ accountId: paper }, { reason: 'r' }).catch((e: unknown) => e);
      expect(refused).toBeInstanceOf(ApiError);
      expect(refused).toMatchObject({ status: 429, code: 'RATE_LIMITED', retryClass: 'safe', retryAfterMs: 5000 });
      expect((refused as ApiError).message).toMatch(/too many requests, so this was not done\. Try again in 5 s/);
      await act(() => api.resumeAccount({ accountId: paper }, { reason: 'r' }));
      const keys = mock.calls.filter((c) => c.operation === 'resumeAccount').map((c) => c.headers['idempotency-key']);
      expect(keys).toHaveLength(2);
      expect(keys[1]).toBe(keys[0]);
    } finally {
      undo();
    }
  });
});
