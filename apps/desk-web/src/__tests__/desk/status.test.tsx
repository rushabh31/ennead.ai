// @vitest-environment jsdom
/**
 * Real desk 6.2 rows 1-8, 13, 17, 19: the Desk status card, the banners, the Room's empty state.
 * deviations: desk-status-card, status-banners-discovery, room-empty-real, golive-first-use, demo-on-real-install
 */
import { render } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import type { DeskStatus } from '../../api/types';
import { resetClient } from '../../api/client';
import { createMock, installMock } from '../../mocks';
import { resetUi } from '../../room/uiState';
import RoomScreen from '../../screens/room';
import { stepClasses } from '../../screens/desk/StatusCard';
import { copy } from '../../copy';
import { deskBanners } from '../../shell/status';
import { StoreProvider, type Store } from '../../state/store';
import { driveWorld, renderDesk, settled } from './helpers';

const text = (sel: string) => document.querySelector(sel)?.textContent ?? '';
const STEPS = ['Scan', 'Calibrate', 'Watch', 'Enter', 'Manage', 'Exit', 'Receipt'];

function status(over: Partial<DeskStatus> = {}): DeskStatus {
  return {
    workspace_kind: 'real',
    stage: 'SCAN_PENDING',
    stage_reason: null,
    market: { session: 'closed', opens_at: '2026-12-03T14:30:00Z', closes_at: null, session_date: '2026-12-03' },
    feed: { state: 'ok', age_ms: 1000, kinds: [] },
    discovery: {
      enabled: true,
      phase: 'done',
      total: 20,
      done: 7,
      session_date: '2026-12-02',
      last_scan_at: '2026-12-02T13:00:00Z',
      considered: 45,
      passed_filter: 20,
      calibrated: 20,
      with_edge: 2,
      source_status: { base: 'ok', screener: 'ok' },
      next_scan_at: '2026-12-03T13:00:00Z',
    },
    watching: [
      { symbol: 'AAPL', strategy_version_id: 'sv1', strategy_name: 'Event continuation', score_bp: '12', valid_until: null },
      { symbol: 'MSFT', strategy_version_id: 'sv1', strategy_name: 'Event continuation', score_bp: '9', valid_until: null },
    ],
    lifecycle: null,
    autonomy: { authority: 'review', scan_mode: 'paper', live_mode: 'off', live_sessions_traded: 1, live_sessions_recommended: 3 },
    as_of: '2026-12-02T15:00:00Z',
    ...over,
  };
}
const run = (step: NonNullable<DeskStatus['lifecycle']>['step']): DeskStatus['lifecycle'] => ({
  run_id: '00000000-0000-0000-0000-000000000001',
  display_id: 'R-1',
  symbol: 'AAPL',
  status: 'Open',
  step,
  quantity: '10',
  entry_price: '190.10',
  stop_price: '188.00',
  stop_state: 'working',
  target_prices: [],
  realized_net: null,
  reason_code: null,
  reason: null,
});

/** stage -> [headline, current step (null = every step done), lifecycle] */
const CASES: [string, Partial<DeskStatus>, string, string | null][] = [
  ['SETUP_NEEDED', { stage: 'SETUP_NEEDED', stage_reason: 'INGEST_OFF' }, 'Finish setup so the crew can read market data', 'Scan'],
  ['FEED_DOWN', { stage: 'FEED_DOWN' }, 'Market data is not arriving', 'Scan'],
  ['MARKET_CLOSED', { stage: 'MARKET_CLOSED' }, 'The market is closed', 'Scan'],
  ['SCAN_PENDING', { stage: 'SCAN_PENDING' }, 'The crew has not scanned today yet', 'Scan'],
  // the scan in progress counts `total`, not the last scan's `considered`; while gathering sources there is no count
  ['SCANNING', { stage: 'SCANNING', discovery: { ...status().discovery, phase: 'filter' } }, 'Scanning 20 stocks', 'Scan'],
  ['SCANNING sources', { stage: 'SCANNING', discovery: { ...status().discovery, phase: 'sources', total: 4 } }, 'Gathering stocks to scan', 'Scan'],
  ['CALIBRATING', { stage: 'CALIBRATING' }, 'Calibrating 7 of 20', 'Calibrate'],
  ['NO_EDGE', { stage: 'NO_EDGE' }, 'No trade today: none of 20 showed an edge', 'Calibrate'],
  ['NO_EDGE NO_FOLLOWING_MANDATE', { stage: 'NO_EDGE', stage_reason: 'NO_FOLLOWING_MANDATE' }, '2 showed an edge but no mandate follows the shortlist', 'Calibrate'],
  ['WATCHING', { stage: 'WATCHING' }, 'Watching AAPL and MSFT for an entry', 'Watch'],
  ['WATCHING nothing', { stage: 'WATCHING', watching: [] }, "Nothing to watch yet: turn on the crew's shortlist or add a stock under Always include", 'Watch'],
  ['WATCHING MANUAL_START', { stage: 'WATCHING', stage_reason: 'MANUAL_START' }, 'Scanned 45, calibrated 20, 2 showed an edge', 'Watch'],
  ['RESEARCHING', { stage: 'RESEARCHING', lifecycle: run('research') }, 'The crew is researching AAPL', 'Enter'],
  ['PROPOSAL_READY', { stage: 'PROPOSAL_READY', lifecycle: run('decide') }, 'A proposal for AAPL is waiting for you', 'Enter'],
  ['ORDER_SENT', { stage: 'ORDER_SENT', lifecycle: run('enter') }, 'The entry order for AAPL is sent', 'Enter'],
  ['IN_POSITION', { stage: 'IN_POSITION', lifecycle: run('manage') }, 'In position in AAPL, the stop is resting', 'Manage'],
  ['CLOSED', { stage: 'CLOSED', lifecycle: run('receipt') }, 'The AAPL trade is closed; the receipt is ready', null],
  ['PAUSED', { stage: 'PAUSED', stage_reason: 'ACCOUNT_PAUSED' }, 'New entries are paused', 'Scan'],
  ['LIMIT_REACHED', { stage: 'LIMIT_REACHED', stage_reason: 'DAILY_LOSS_LATCHED' }, 'A loss limit is reached; new entries wait for the reset', 'Scan'],
];

test('every calibration and live skip code has plain wording', () => {
  for (const code of ['too_few_trades', 'too_few_sessions', 'thin_data', 'short_span', 'price_out_of_range', 'no_exit_policy', 'NO_MODEL_SUPPORT', 'NO_POSITIVE_SCORE', 'LIVE_LOCKED', 'NEEDS_APPROVAL'])
    expect(copy.deskStatus.skip[code], code).toBeTruthy();
});

describe('stepClasses', () => {
  test.each(CASES)('%s', (_, over, __, cur) => {
    const classes = stepClasses(status(over));
    const at = cur ? STEPS.indexOf(cur) : STEPS.length;
    expect(classes).toEqual(STEPS.map((_, i) => (i < at ? 'done' : i === at ? 'cur' : '')));
  });
  test('an old lifecycle does not move the steps of a scan stage', () => {
    expect(stepClasses(status({ stage: 'NO_EDGE', lifecycle: run('receipt') })).indexOf('cur')).toBe(1);
  });
});

describe('desk-status-card: the Desk on a real workspace', () => {
  const real = (over: Partial<DeskStatus>) => (m: Parameters<typeof driveWorld.quiet>[0]) => {
    driveWorld.quiet(m);
    m.override('getDeskStatus', () => status(over));
    m.override('getAccountSummary', (b: any) => ({ ...b, workspace_kind: 'real' }));
  };

  test.each(CASES)('%s: headline, current step, buttons', async (name, over, head, cur) => {
    await renderDesk('desk', real(over));
    const card = document.querySelector('section.card.clear')!;
    expect(card.querySelectorAll('h2')).toHaveLength(1);
    expect(text('.clear h2')).toBe(head);
    expect(text('.clear .astep.cur') || null).toBe(cur);
    const links = [...card.querySelectorAll('.actions a.btn')].map((a) => [a.textContent, a.getAttribute('href')]);
    expect(links).toEqual([
      name === 'SETUP_NEEDED' ? ['Open Broker connections', '#brokers'] : ['See the candidates', '#opportunities'],
      ['Edit limits', '#mandates'],
    ]);
    if (name === 'WATCHING MANUAL_START') {
      expect(card.textContent).not.toContain('for an entry');
      expect(card.textContent).not.toContain('waits for a signal');
      expect(text('.clear p.muted')).toBe('The crew found candidates; start a run from the list.');
    }
    if (name === 'SETUP_NEEDED') expect(text('.clear p.muted')).toContain('Market data ingest is off on this install.');
  });

  test.each([
    ['DRAWDOWN_LATCHED', 'Paused: the drawdown limit was reached.'],
    ['COOLDOWN_ACTIVE', 'Cooling down after a loss before the next entry.'],
  ])('LIMIT_REACHED %s says why in plain words', async (reason, sentence) => {
    await renderDesk('desk', real({ stage: 'LIMIT_REACHED', stage_reason: reason }));
    expect(text('.clear p.muted')).toContain(sentence);
    expect(text('.clear p.muted')).not.toContain(reason);
  });

  test.each([
    ['SCAN_PENDING', 'NO_SYMBOLS_YET', 'No stocks are listed yet; the crew adds them with its first scan.'],
    ['NO_EDGE', 'LIVE_LOCKED', 'Live access is locked. Nothing new trades live until you type GO LIVE again.'],
    ['NO_EDGE', 'NEEDS_APPROVAL', 'No watched stock has a calibration a person approved for live yet.'],
    ['WATCHING', 'LIVE_REVIEW', 'Live access is set to review every proposal: you approve each live entry.'],
    ['CLOSED', 'STILL_WATCHING', 'The crew is still watching the shortlist for another entry today.'],
  ] as const)('%s %s says why in plain words', async (stage, reason, sentence) => {
    await renderDesk('desk', real({ stage, stage_reason: reason }));
    expect(text('.clear p.muted')).toContain(sentence);
    expect(text('.clear p.muted')).not.toContain(reason);
    expect(text('.clear p.muted')).not.toContain('ingest is off');
  });

  test('pills, the scan counts as given, the market time in the workspace zone', async () => {
    await renderDesk('desk', real({ stage: 'MARKET_CLOSED' }));
    const pills = [...document.querySelectorAll('.clear .actions .pill')].map((p) => p.textContent);
    expect(pills).toEqual(['Review mode · asks before each order', 'Market closed · opens 09:30 ET']);
    expect(text('.clear .eyebrow')).toBe("Today's scan · the crew chose these, you set the rules");
    const quad = [...document.querySelectorAll('.clear .quad.quad4 > div')].map((d) => [d.querySelector('small')!.textContent, d.querySelector('b')!.textContent]);
    expect(quad).toEqual([
      ['Scanned', '45'],
      ['Passed filters', '20'],
      ['Calibrated', '20'],
      ['Showed an edge', '2'],
    ]);
    expect(document.querySelector('.clear .notice')).toBeNull(); // the paper book has no first-use advice
  });

  test('market open: mint pill with a live dot; automatic authority: vio pill', async () => {
    await renderDesk(
      'desk',
      real({ stage: 'WATCHING', market: { session: 'open', opens_at: null, closes_at: null, session_date: null }, autonomy: { ...status().autonomy, authority: 'auto_paper' } }),
    );
    const pills = document.querySelectorAll('.clear .actions .pill');
    expect(pills[0]!.className).toBe('pill vio');
    expect(pills[1]!.className).toBe('pill mint');
    expect(pills[1]!.querySelector('.dot.live')).not.toBeNull();
    expect(pills[1]!.textContent).toBe('Market open');
  });

  test('golive-first-use: the live book shows the advice while traded < recommended', async () => {
    await renderDesk(
      'desk',
      (m) => {
        real({ stage: 'NO_EDGE' })(m);
        m.world!.runs.filter((r: any) => m.world!.isPending(r)).forEach((r: any) => m.world!.decline(r));
      },
      'live',
    );
    expect(text('.clear .notice')).toBe('Recommended: supervise the first 3 live sessions in review mode. 1 of 3 so far. This is advice, not a lock.');
  });

  test('a demo workspace with a run renders the AutoPanel exactly as before', async () => {
    await renderDesk('desk', driveWorld.quiet);
    expect(text('.clear h2')).toBe('No trade was placed on KITE.');
    expect(document.querySelector('.clear .quad.quad4 small')!.textContent).toBe('Capital');
    expect(document.body.textContent).not.toContain("Today's scan");
  });
});

describe('status-banners-discovery and demo-on-real-install', () => {
  const store = (s: DeskStatus) => ({ deskStatus: s }) as unknown as Store;
  test('normal states raise nothing', () => {
    expect(deskBanners(store(status()))).toEqual([]);
    expect(deskBanners({ deskStatus: undefined } as unknown as Store)).toEqual([]);
  });
  test('feed down, stale, screener unavailable, scan failed', () => {
    expect(deskBanners(store(status({ feed: { state: 'down', age_ms: null, kinds: [] } })))).toEqual([
      'Market data is not arriving. New entries wait; open positions keep their stops.',
    ]);
    expect(deskBanners(store(status({ feed: { state: 'stale', age_ms: 95_000, kinds: [] } })))).toEqual([
      'Market data is 95 s old. New entries wait for fresh quotes.',
    ]);
    const d = status().discovery;
    expect(deskBanners(store(status({ discovery: { ...d, phase: 'failed', source_status: { base: 'ok', screener: 'unavailable' } } })))).toEqual([
      "Alpaca's most-active list is unavailable. The crew scanned the base list and your pins.",
      "Today's scan failed. It is tried again in five minutes.",
    ]);
    // Coordinator M1: the worker's reason when it gave one.
    expect(deskBanners(store(status({ discovery: { ...d, phase: 'failed', last_error: 'The asset list did not load from Alpaca.' } })))).toEqual([
      "Today's scan failed: The asset list did not load from Alpaca. It is tried again in five minutes.",
    ]);
  });
  test('a demo workspace with a running feed says so; the simulator demo (feed off) does not', () => {
    expect(deskBanners(store(status({ workspace_kind: 'demo' })))).toEqual([
      'This desk still shows the demo workspace (recorded session, synthetic prices). See the guide to move to real data.',
    ]);
    expect(deskBanners(store(status({ workspace_kind: 'demo', feed: { state: 'off', age_ms: null, kinds: [] } })))).toEqual([]);
  });
});

describe('room-empty-real', () => {
  async function renderRoom(kind: 'real' | 'demo') {
    resetClient();
    resetUi();
    const mock = createMock({ engine: 'ennead' });
    mock.override('listRuns', (b: any) => ({ ...b, items: [], next_cursor: null }));
    mock.override('getAccountSummary', (b: any) => ({ ...b, workspace_kind: kind }));
    const uninstall = installMock(mock);
    resetClient();
    const view = render(
      <StoreProvider>
        <main id="main">
          <RoomScreen />
        </main>
      </StoreProvider>,
    );
    await settled(mock);
    return () => {
      view.unmount();
      uninstall();
    };
  }
  test('a real workspace with no run says what starts one and links the Desk', async () => {
    const done = await renderRoom('real');
    expect(text('#main .empty')).toBe('No run yet. The crew starts one when a watched stock gives a signal. Desk');
    expect(document.querySelector('#main .empty a.btn')!.getAttribute('href')).toBe('#desk');
    done();
  });
  test('a demo workspace with no run is unchanged', async () => {
    const done = await renderRoom('demo');
    expect(text('#main .empty')).toBe('No research runs yet.');
    done();
  });
});
