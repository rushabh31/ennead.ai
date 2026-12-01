/** R5-2 / R5-11: the room adapter on a wall-clock (Market) snapshot: positions re-based from session minutes, labels. */
import { barIndex, minuteLabel, normalize, slotsFor } from '../../room/data';
import { mergeActivity } from '../../state/store';
import { secondsLeft, mmss } from '../../room/countdown';
import { firstRun, snapshotOf, useEnnead } from '../data/helpers';

describe('barIndex', () => {
  test('identity for a fixture (bar i is minute i)', () => {
    const { posOf, minuteOf } = barIndex([0, 1, 2, 3], 0);
    expect([0, 1, 2, 3, 7].map(posOf)).toEqual([0, 1, 2, 3, 7]);
    expect(minuteOf(5)).toBe(5);
  });
  test('sparse wall-clock bars: a minute maps to the last bar at or before it, minutes after the last bar extend', () => {
    // IEX bars at 10:00, 10:01, 10:04 (minutes 30, 31, 34)
    const { posOf, minuteOf } = barIndex([30, 31, 34], 0);
    expect(posOf(30)).toBe(0);
    expect(posOf(33)).toBe(1);
    expect(posOf(34)).toBe(2);
    expect(posOf(36)).toBe(4);
    expect(posOf(12)).toBe(0);
    expect([0, 1, 2, 4].map(minuteOf)).toEqual([30, 31, 34, 36]);
  });
  test('no bar yet: positions count from the clock', () => {
    expect(barIndex([], 40).posOf(42)).toBe(2);
  });
});

test('labels are New York time of session start + minute; the fixture keeps "10:MM"', () => {
  expect(minuteLabel('2026-11-20T15:00:00Z', 5)).toBe('10:05');
  expect(minuteLabel('2026-11-20T14:30:00Z', 0)).toBe('09:30');
  expect(minuteLabel('2026-11-20T14:30:00Z', 389)).toBe('15:59');
  expect(slotsFor(24)).toBe(32);
  expect(slotsFor(100)).toBe(108);
});

test('a Market snapshot normalizes to the same positions as the fixture it replays, with wall-clock labels', async () => {
  const mock = useEnnead();
  const paper = await firstRun('paper');
  const fixture = normalize(await snapshotOf(paper.run_id, 'paper'));
  const m = mock.world!.mandates.find((x) => x.env === 'paper')!;
  const r = mock.world!.newRun(m, '', { symbol: 'KITE' });
  mock.advance(10, r.uuid);
  const raw = await snapshotOf(r.uuid, 'paper');
  expect(raw.clock.clock_kind).toBe('wall');
  // the server's shape: every minute since the open (0..clock.bar), and the MarketRunView
  expect(raw.bars[0]!.bar).toBe(0);
  expect(raw.bars.at(-1)!.bar).toBe(raw.clock.bar);
  expect((raw as unknown as { market: { symbol: string; decision_seconds_left: number } }).market).toMatchObject({ symbol: 'KITE', decision_seconds_left: 60 });
  expect(raw.run.fixture).toBeNull();
  const d = normalize(raw);
  expect(d.market && d.wall).toBe(true);
  // the room shows the run from its first minute (10:00, minute 30), not the whole session since 09:30
  expect(d.bars).toHaveLength(11);
  expect(d.dataLabel).toBe('Real market data · Alpaca IEX feed');
  expect(d.decisionExpiresAt).not.toBeNull();
  expect(d.clock.bar).toBe(10);
  expect(d.decisionBar).toBe(10);
  expect(d.events.map((e) => e.bar)).toEqual(fixture.events.filter((e) => e.bar <= 10).map((e) => e.bar));
  expect(d.phases.map((p) => [p.name, p.start])).toEqual(fixture.phases.map((p) => [p.name, p.start]));
  expect(d.label(0)).toBe('10:00');
  expect(d.label(10)).toBe('10:10');
  expect(d.slots).toBe(32);
  expect(d.lanes.every((l) => l.done === Infinity || l.done <= 32)).toBe(true);
});

test('countdown: whole seconds left on the server clock, never negative', () => {
  expect(secondsLeft('2026-11-20T15:11:00Z', 0, Date.parse('2026-11-20T15:10:00.200Z'))).toBe(60);
  expect(secondsLeft('2026-11-20T15:11:00Z', 30_000, Date.parse('2026-11-20T15:10:00Z'))).toBe(30);
  expect(secondsLeft('2026-11-20T15:11:00Z', 0, Date.parse('2026-11-20T15:12:00Z'))).toBe(0);
  expect(secondsLeft(null, 0)).toBeNull();
  expect(mmss(60)).toBe('1:00');
  expect(mmss(9)).toBe('0:09');
});

test('mergeActivity keeps older rows and puts the new first-page rows on top; asks for a full read past a page', () => {
  const row = (m: string) => ({ time: '2026-11-20T15:10:00Z', kind: 'Research' as const, message: m });
  const held = [row('b'), row('a')];
  expect(mergeActivity(held, [row('d'), row('c'), row('b')])).toEqual([row('d'), row('c'), row('b'), row('a')]);
  expect(mergeActivity(held, [row('b')])).toEqual(held);
  expect(mergeActivity(held, [row('z'), row('y')])).toBeNull();
  expect(mergeActivity([], [row('x')])).toEqual([row('x')]);
});
