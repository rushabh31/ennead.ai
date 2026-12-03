// @vitest-environment jsdom
// deviation: room-chart-strategy-label
// deviation: room-exit-cause-marker
/**
 * The chart's strategy label and exit attribution (Fable chart spec §1): one marker per sell fill, coloured and worded by
 * its cause; the Position monitor's request pins role 7 on its candle; the summary names the strategy and the close.
 * `tradeAt` is wrapped so each test injects the `sells` it needs.
 */
import { cleanup, render } from '@testing-library/react';
import { afterEach, describe, expect, test, vi } from 'vitest';
import { normalize, type ExitCause, type RoomData, type SellMark } from '../../room/data';
import { agentColor } from '../../ui/primitives';
import { Chart } from '../../room/Chart';
import { StoreProvider } from '../../state/store';

let injected: SellMark[] = [];
vi.mock('../../room/data', async (orig) => {
  const m = await orig<typeof import('../../room/data')>();
  return { ...m, tradeAt: (d: RoomData, sh: number) => ({ ...m.tradeAt(d, sh), sells: injected.filter((s) => s.ev.bar <= sh) }) };
});

afterEach(() => {
  cleanup();
  injected = [];
});

const bars = Array.from({ length: 24 }, (_, i) => ({ open: '50.00', high: '50.20', low: '49.90', close: (50 + i / 100).toFixed(2) }));
const ev = (seq: number, bar: number, role: number, type: string, kind: string, title: string, qty = 0, price = '0.00') => ({
  seq, event_id: 'e' + seq, type, tape: true, evidence_refs: [],
  display: { bar, role, kind, title, detail: title, qty, price },
});
const events = [
  ev(1, 8, 4, 'strategy.selected', 'Pick', 'Event continuation v5'),
  ev(2, 10, 6, 'proposal.created', 'Plan', 'Plan v1 proposed'),
  ev(3, 12, -1, 'fill.booked', 'Buy', 'Entry fill', 40, '50.00'),
  ev(4, 19, -1, 'fill.booked', 'Sell', 'Sold', -25, '50.75'),
  ev(5, 22, -1, 'fill.booked', 'Sell', 'Closed', -15, '50.60'),
];
const snapshot = {
  run: { run_id: 'r1', display_id: 'R-1042', environment: 'paper', status: 'Closed' },
  clock: { bar: 23, session_start: '2026-11-20T15:00:00Z' },
  instrument: { symbol: 'KITE' },
  bars,
  events,
  decision: null,
  plan: {
    revision: 1,
    levels: [
      { kind: 'target1', price: '50.75', qty: 25, pnl: '18.00' },
      { kind: 'entry', price: '50.03', qty: 40, pnl: null },
      { kind: 'stop', price: '49.50', qty: 40, pnl: '-24.80' },
    ],
    revisions: [{ revision: 1, bar: 10, text: 'Plan v1 proposed' }],
    invalidations: [],
    time_limit_bar: 23,
  },
  phases: [],
  votes: [],
  dissents: [],
  position: null,
};

const base = (over: Partial<RoomData> = {}): RoomData => ({
  ...normalize(snapshot as never),
  strategyName: 'Event continuation v5',
  strategyBar: 8,
  ...over,
});
const fill = (bar: number) => base().events.find((e) => e.bar === bar && e.type === 'fill.booked')!;
const sell = (cause: ExitCause, closes: boolean, requestBar: number | null = null): SellMark => ({
  ev: fill(closes ? 22 : 19),
  cause,
  closes,
  requestBar,
});

const draw = (d: RoomData, sh = 23) => render(
    <StoreProvider keys={[]}>
      <Chart d={d} sh={sh} filter={null} hover={null} staticMode neg={null} />
    </StoreProvider>,
  );
const label = () => [...document.querySelectorAll<HTMLElement>('.plot .mk')].find((e) => e.textContent?.endsWith('predicted levels'));
/** a colour as the DOM writes it back */
const css = (c: string) => {
  const el = document.createElement('i');
  el.style.background = c;
  return el.style.background;
};
const marker = (k: 'exit' | 't1') => [...document.querySelectorAll<HTMLElement>('.plot .mk.k-' + k)];
const dot = (k: 'exit' | 't1') => [...document.querySelectorAll<HTMLElement>('.plot .pt.k-' + k)];

describe('strategy label', () => {
  test('bottom-left in the plot, from the selection bar on', () => {
    draw(base());
    const el = label()!;
    expect(el.textContent).toBe('Event continuation v5 · predicted levels');
    expect(el.className).toBe('mk ov k-plan plain mk-v1');
    expect(el.style.left).toBe('6px');
    expect(el.style.top).toBe('calc(100% - 42px)');
    expect(el.parentElement?.classList.contains('plot')).toBe(true);
  });
  test('absent before the selection bar, without a strategy, on an abstained or declined run', () => {
    draw(base(), 7);
    expect(label()).toBeUndefined();
    cleanup();
    draw(base({ strategyName: null, strategyBar: null }));
    expect(label()).toBeUndefined();
    cleanup();
    draw(base({ status: 'Abstained' }));
    expect(label()).toBeUndefined();
    cleanup();
    draw(base({ status: 'Declined', decisionBar: 9 }));
    expect(label()).toBeUndefined();
  });
});

describe('exit markers by cause', () => {
  const rows: [ExitCause, boolean, string, string, string, string][] = [
    ['scale_out', false, 'var(--green)', 'mk-t1', 't1', 'Target 1 · sold 25 @ 50.75'],
    ['final_target', true, 'var(--green)', 'mk-t1', 'exit', 'Exit · target 2 · 15 @ 50.60'],
    ['stop', true, 'var(--red)', 'mk-exit', 'exit', 'Exit · stop hit · 15 @ 50.60'],
    ['stop_breached', true, 'var(--red)', 'mk-exit', 'exit', 'Exit · stop hit · 15 @ 50.60'],
    ['trailing', true, 'var(--red)', 'mk-exit', 'exit', 'Exit · stop hit · 15 @ 50.60'],
    ['flatten', true, 'var(--red)', 'mk-exit', 'exit', 'Exit · your flatten · 15 @ 50.60'],
    ['time_stop', true, 'var(--amber)', 'mk-gate', 'exit', 'Exit · time limit · 15 @ 50.60'],
    ['session_close', true, 'var(--amber)', 'mk-gate', 'exit', 'Exit · session close · 15 @ 50.60'],
    ['agent_exit', true, agentColor(7), 'mk-gate', 'exit', 'Exit · Position monitor · 15 @ 50.60'],
    ['agent_exit', false, agentColor(7), 'mk-gate', 't1', 'Position monitor · sold 25 @ 50.75'],
  ];
  test.each(rows)('%s (closes %s)', (cause, closes, colour, cls, k, text) => {
    injected = [sell(cause, closes)];
    draw(base());
    const m = marker(k as 'exit' | 't1');
    expect(m.map((e) => e.textContent)).toEqual([text]);
    expect(m[0]!.className).toBe(`mk ov k-${k} ${cls}`);
    const p = dot(k as 'exit' | 't1');
    expect(p).toHaveLength(1);
    expect(p[0]!.style.background).toBe(css(colour));
  });
  test('one marker per sell; the stop-hit default is gone when a cause is known', () => {
    injected = [sell('scale_out', false), sell('time_stop', true)];
    draw(base());
    expect(marker('t1').map((e) => e.textContent)).toEqual(['Target 1 · sold 25 @ 50.75']);
    expect(marker('exit').map((e) => e.textContent)).toEqual(['Exit · time limit · 15 @ 50.60']);
    expect(document.querySelector('.plot')!.textContent).not.toContain('stop hit');
  });
});

describe('the monitor request pin and the summary', () => {
  const pins = (bar: number) => {
    // pins share their candle's left; read the candle body at the same bar for it
    const left = document.querySelectorAll<HTMLElement>('.plot .bd')[bar]!.style.left;
    return [...document.querySelectorAll<HTMLElement>('.plot .pin')].filter((p) => p.style.left === left).map((p) => p.style.background);
  };
  test('role 7 joins the pin stack at the request bar', () => {
    injected = [sell('agent_exit', true, 20)];
    draw(base());
    expect(pins(20)).toContain(css(agentColor(7)));
    expect(pins(21)).not.toContain(css(agentColor(7)));
  });
  test('no monitor pin for other causes', () => {
    injected = [sell('time_stop', true, 20)];
    draw(base());
    expect(pins(20)).not.toContain(css(agentColor(7)));
  });
  test('the aria summary names the strategy and, once flat, the cause and time', () => {
    injected = [sell('time_stop', true)];
    draw(base());
    const summary = document.querySelector('.tvchart')!.getAttribute('aria-label')!;
    expect(summary).toContain('Strategy Event continuation v5.');
    expect(summary).toMatch(/Closed by time limit at \d\d:\d\d ET\./);
    cleanup();
    injected = [sell('scale_out', false)];
    draw(base());
    expect(document.querySelector('.tvchart')!.getAttribute('aria-label')).not.toContain('Closed by');
  });
});
