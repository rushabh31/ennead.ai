/**
 * The Room adapter on snapshots the way the real server sends them: the earnings fixture has no Target 2, one dissent
 * and a time stop at bar 23, and none of the optional Room fields (planned phases, position_by_bar, trade, dissent
 * summary, runner-up note, rationale). Shapes follow contracts/test-vectors/room.json.
 */
import { describe, expect, test } from 'vitest';
import { normalize, tradeAt } from '../../room/data';

const bars = Array.from({ length: 24 }, (_, i) => ({ open: '50.00', high: '50.20', low: '49.90', close: (50 + i / 100).toFixed(2) }));
const ev = (seq: number, bar: number, role: number, kind: string, title: string, qty = 0, price = '0.00') => ({
  seq, event_id: 'e' + seq, type: kind === 'Buy' || kind === 'Sell' ? 'fill.booked' : 'proposal.created', tape: true, evidence_refs: [],
  display: { bar, role, kind, title, detail: title, qty, price },
});
const events = [
  ev(1, 10, 6, 'Plan', 'Plan v1 proposed'),
  ev(2, 12, -1, 'Buy', 'Entry fill', 16, '50.00'),
  ev(3, 13, -1, 'Buy', 'Entry fill', 24, '50.05'),
  ev(4, 19, -1, 'Sell', 'Target 1', -25, '50.75'),
  ev(5, 23, -1, 'Sell', 'Closed', -15, '50.60'),
];

const snapshot = (bar: number, extra: Record<string, unknown> = {}) => ({
  run: { run_id: 'r1', display_id: 'R-1042', environment: 'paper', status: bar >= 23 ? 'Closed' : 'Open' },
  clock: { bar, session_start: '2026-11-20T15:00:00Z' },
  instrument: { symbol: 'KITE' },
  bars,
  events,
  decision: null,
  // the earnings fixture: no target 2, a time stop at bar 23, no `time_limit_label`
  plan: {
    revision: 1,
    levels: [
      { kind: 'target1', price: '50.75', qty: 25, pnl: '18.00' },
      { kind: 'entry', price: '50.03', qty: 40, pnl: null },
      { kind: 'stop', price: '49.50', qty: 40, pnl: '-24.80' },
    ],
    revisions: [{ revision: 1, bar: 10, text: 'Plan v1 proposed' }],
    invalidations: ['A one-minute close is at or below 50.60', 'It is still open at 10:23 ET'],
    time_limit_bar: 23,
  },
  // phases as the room.json vector lists them: started ones only, no `started` flag
  phases: [
    { name: 'Research', start_bar: 0, end_bar: 8 },
    { name: 'Decide', start_bar: 8, end_bar: 11 },
    { name: 'Enter', start_bar: 11, end_bar: null },
  ],
  votes: [],
  dissents: [{ role: 5, severity: 'Medium', bar: 9, on_plan: 'v1', claim: 'A stop can fill well below its trigger. More text.', topic: 'gap risk', answer: null }],
  position: { held_qty: 40, confirmed_protective_qty: 40, desired_protective_qty: 40, uncovered_qty: 0, avg_entry_price: '50.03' },
  ...extra,
});

describe('room adapter: fields the server does not send are optional', () => {
  test('phases without `started` are all started; planned phases without bars are not drawn', () => {
    const d = normalize(snapshot(12) as never);
    expect(d.phases.map((p) => [p.name, p.started, p.start, p.end])).toEqual([
      ['Research', true, 0, 8],
      ['Decide', true, 8, 11],
      ['Enter', true, 11, 13],
    ]);
    const planned = normalize(
      snapshot(12, {
        phases: [
          { name: 'Enter', start_bar: 11, end_bar: null, started: true },
          { name: 'Manage', start_bar: null, end_bar: null, started: false },
          { name: 'Exit', start_bar: 22, end_bar: 24, started: false },
        ],
      }) as never,
    );
    expect(planned.phases.map((p) => [p.name, p.started])).toEqual([['Enter', true], ['Exit', false]]);
  });

  test('no Target 2, one dissent without a summary, a time stop at bar 23', () => {
    const d = normalize(snapshot(12) as never);
    expect(d.plan?.levels.map((l) => l.kind)).toEqual(['target1', 'entry', 'stop']);
    expect(d.plan?.timeLimitBar).toBe(23);
    expect(d.dissents).toHaveLength(1);
    expect(d.dissents[0]!.summary).toBeNull();
    expect(normalize(snapshot(12, { plan: { ...snapshot(12).plan, time_limit_bar: undefined } }) as never).plan?.timeLimitBar).toBeNull();
  });

  test('without position_by_bar the position at the clock bar stands in and earlier bars read as flat', () => {
    const d = normalize(snapshot(15) as never);
    expect(d.positionByBar).toEqual([]);
    expect(tradeAt(d, 15).held).toBe(40);
    expect(tradeAt(d, 15).avg).toBe('50.03');
    expect(tradeAt(d, 11).held).toBe(0);
  });
});

describe('room adapter: the per-bar position and the kept entry', () => {
  const positionByBar = Array.from({ length: 24 }, (_, i) =>
    i < 12 ? { shares: 0, avg_entry_price: null } : i < 13 ? { shares: 16, avg_entry_price: '50.00' } : i < 19 ? { shares: 40, avg_entry_price: '50.03' } : i < 23 ? { shares: 15, avg_entry_price: '50.03' } : { shares: 0, avg_entry_price: '50.03' },
  );
  const d = normalize(snapshot(23, { position_by_bar: positionByBar, trade: { entry_avg_price: '50.03', entry_qty: 40 }, position: null }) as never);

  test('held shares come from the series, never from adding fills', () => {
    expect([12, 14, 20, 23].map((b) => tradeAt(d, b).held)).toEqual([16, 40, 15, 0]);
  });

  test('bought quantity: the shares held until a sell, then the kept entry; average after the exit', () => {
    expect(tradeAt(d, 12)).toMatchObject({ buyQty: 16, avg: '50.00', full: false });
    expect(tradeAt(d, 14)).toMatchObject({ buyQty: 40, avg: '50.03', full: false });
    expect(tradeAt(d, 20)).toMatchObject({ buyQty: 40, avg: '50.03' });
    expect(tradeAt(d, 23)).toMatchObject({ buyQty: 40, avg: '50.03' });
  });

  test('the scale-out and the closing sell are told apart by the shares left', () => {
    expect(tradeAt(d, 20).t1?.bar).toBe(19);
    expect(tradeAt(d, 20).exit).toBeUndefined();
    expect(tradeAt(d, 23).exit?.bar).toBe(23);
  });

  test('optional extras are read when present', () => {
    const x = normalize(
      snapshot(12, {
        dissents: [{ role: 5, severity: 'Medium', bar: 9, on_plan: 'v1', claim: 'c', topic: 'gap risk', summary: ' a stop can fill below its trigger ', answer: null }],
      }) as never,
    );
    expect(x.dissents[0]!.summary).toBe('a stop can fill below its trigger');
  });
});
