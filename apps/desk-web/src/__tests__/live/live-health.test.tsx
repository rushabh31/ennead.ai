// @vitest-environment jsdom
import { describe, expect, test } from 'vitest';
import { act, mountRoute, settled, text } from '../admin/helpers';

// The contract's health report has no `live` block until S4 freezes it, so the default mock omits it and these tests add it.
const BASE = {
  operator_enabled: true, mode: 'full', live_ready: false, blocked_reason: null, authority_expires_at: null, revoked_at: null,
  worker_healthy: true, worker_lease_expires_at: null, venue_break: null, live_exposure: '0.00', build: 'release',
};
const live = (patch: Record<string, unknown>) => (mock: any) =>
  mock.override('getHealthReport', (j: any) => ({ ...j, live: { ...BASE, ...patch } }));

const VENUE = 'Live venue not ready: new entries blocked; stops and exits still route.';
const EXITS = 'Live trading is off. The desk is only closing your open live position: stops and exits route, no new entries.';

describe('live book health notices', () => {
  test('live_book_shows_venue_break_banner', async () => {
    await mountRoute('desk', { env: 'live' }, live({ venue_break: { kind: 'venue_unreadable', opened_at: '2026-11-20T15:00:00Z', detail: 'account unreadable' } }));
    expect(text()).toContain(VENUE);
    expect(text()).toContain('account unreadable');
    expect(text()).toContain('Seen');
  });

  test('live_book_shows_worker_stale_banner', async () => {
    await mountRoute('desk', { env: 'live' }, live({ worker_healthy: false }));
    expect(text()).toContain(VENUE);
  });

  test('a worker fact the server did not state is unknown, never a banner and never "healthy"', async () => {
    const { worker_healthy: _w, venue_break: _v, build: _b, ...stated } = BASE;
    await mountRoute('desk', { env: 'live' }, (mock: any) =>
      mock.override('getHealthReport', (j: any) => ({ ...j, live: stated })));
    expect(text()).not.toContain(VENUE);
    expect(text()).not.toContain('Test build');
  });

  test('live_book_shows_exits_only_banner', async () => {
    await mountRoute('desk', { env: 'live' }, live({ mode: 'exits_only' }));
    expect(text()).toContain(EXITS);
  });

  test('testkit_build_banner', async () => {
    await mountRoute('desk', { env: 'live' }, live({ build: 'testkit' }));
    expect(text()).toContain('Test build: live venue is a local stub.');
  });

  test('egress_disabled_copy', async () => {
    await mountRoute('desk', { env: 'live' }, (mock: any) =>
      mock.override('getHealthReport', (j: any) => ({ ...j, live: { ...BASE, live_ready: true }, egress: { ...j.egress, live: 'disabled' } })));
    expect(text()).toContain('halts every order, stops and exits included');
  });

  test('a healthy live book shows no health notice, and paper never does', async () => {
    await mountRoute('desk', { env: 'live' });
    expect(document.querySelector('#livehealth')).toBeNull();
    await mountRoute('desk', {}, live({ mode: 'exits_only' }));
    expect(document.querySelector('#livehealth')).toBeNull();
  });
});

describe('go live in exits-only mode', () => {
  test('golive_locked_in_exits_only', async () => {
    const { mock } = await mountRoute('golive', {}, live({ mode: 'exits_only' }));
    await settled(mock);
    await act(async () => void 0);
    expect(text()).toContain('only closing your open live position');
    for (const id of ['#armText', '#armBtn']) {
      const el = document.querySelector<HTMLInputElement>(id);
      if (el) expect(el.disabled).toBe(true);
    }
  });
});
