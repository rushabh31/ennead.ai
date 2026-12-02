// @vitest-environment jsdom
import { describe, expect, test } from 'vitest';
import { act, click, mountRoute, settled, text, toastText } from '../admin/helpers';

// The default mock omits the health report's `live` block (a server that could not state it), so these tests add it.
const BASE = {
  operator_enabled: true, mode: 'full', live_ready: false, blocked_reason: null, authority_expires_at: null, revoked_at: null,
  worker_healthy: true, worker_lease_expires_at: null, venue_break: null, live_exposure: false, build: 'release',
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

const breaksOf = (...kinds: string[]) => (mock: any) =>
  mock.override('listAccountBreaks', () => ({
    items: kinds.map((kind, i) => ({ break_id: '00000000-0000-4000-8000-00000000000' + i, account_id: '00000000-0000-4000-8000-000000000099', kind, severity: 'warning', status: 'open', details: {}, disposition: null, created_at: '2026-11-20T15:00:00Z', resolved_at: null, resolved_by: null })),
  }));

describe('live readiness notices', () => {
  test('unprotected_position_banner', async () => {
    await mountRoute('desk', { env: 'live' }, live({ venue_break: { kind: 'unprotected_position', opened_at: '2026-11-20T15:00:00Z', detail: 'AAPL has no stop' } }));
    expect(text()).toContain('not fully protected by its stop');
    expect(text()).toContain('AAPL has no stop');
  });

  test('baseline_drift_banner', async () => {
    await mountRoute('desk', { env: 'live' }, live({ venue_break: { kind: 'live_baseline_drift', opened_at: '2026-11-20T15:00:00Z', detail: 'cash differs' } }));
    expect(text()).toContain('no longer matches what it held when you unlocked');
    expect(text()).toContain('cash differs');
  });

  test('foreign_holding_notice_from_open_breaks', async () => {
    await mountRoute('desk', { env: 'live' }, (mock: any) => {
      live({})(mock);
      breaksOf('foreign_holding')(mock);
    });
    expect(text()).toContain('holds a position the desk did not open');
  });

  test('flag_off_with_exposure_warning_once', async () => {
    await mountRoute('desk', { env: 'live' }, (mock: any) => {
      live({ mode: 'exits_only', live_exposure: true })(mock);
      breaksOf('live_exposure_flag_off')(mock);
    });
    expect(text()).toContain('only closing your open live position');
    expect(text()).not.toContain('still holds exposure');
    await mountRoute('desk', { env: 'live' }, (mock: any) => {
      live({ mode: 'full', live_exposure: true })(mock);
      breaksOf('live_exposure_flag_off')(mock);
    });
    expect(text()).toContain('still holds exposure');
  });

  test('no break notice when breaks are not readable', async () => {
    await mountRoute('desk', { env: 'live' }, live({}));
    expect(document.querySelector('#livehealth')).toBeNull();
  });

  test('exits_only_locks_a_new_live_run', async () => {
    const { mock } = await mountRoute('desk', { env: 'live' }, (m: any) => {
      live({ mode: 'exits_only' })(m);
      m.approveSeed();
      Object.assign(m.world.live, { broker: { broker: 'Alpaca', alias: 'Main live account', ref: 'vault:broker/main' }, limitsSaved: true, authority: 'review', unlocked: true });
    });
    const btn = document.querySelector<HTMLElement>('[data-do=newRun]');
    expect(btn).not.toBeNull();
    await click(btn!);
    await settled(mock);
    expect(toastText()).toContain('new live runs are locked');
    expect(mock.calls.filter((c: any) => c.operation === 'createRun')).toHaveLength(0);
  });

  test('baseline_summary_on_go_live', async () => {
    const { mock } = await mountRoute('golive', {}, (m: any) => {
      m.approveSeed();
      Object.assign(m.world.live, { broker: { broker: 'Alpaca', alias: 'Main live account', ref: 'vault:broker/main' }, limitsSaved: true, authority: 'review', unlocked: true });
      m.override('getLiveAccess', (j: any) => ({ ...j, baseline: { captured_at: '2026-11-20T15:00:00Z', cash: '1000.00', position_count: 2, positions: [{ symbol: 'AAPL', qty: '3' }, { symbol: 'MSFT', qty: '1' }] } }));
    });
    await settled(mock);
    expect(text()).toContain('Account at GO LIVE');
    expect(text()).toContain('2 positions');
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
