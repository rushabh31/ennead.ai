import { describe, expect, test } from 'vitest';
import { copy } from '../../copy';
import { routeAsk } from '../../shell/ask/router';
import { CTX } from './ask-fixtures';

describe('routeAsk', () => {
  test('the eight chips, in the mock order', () => {
    expect(copy.ask.chips.map((c) => routeAsk(c, CTX))).toEqual([
      { kind: 'needs' },
      { kind: 'news' },
      { kind: 'worst' },
      { kind: 'skip', sym: 'VLTA' },
      { kind: 'strategy' },
      { kind: 'challenger' },
      { kind: 'cost' },
      { kind: 'planEdit', planKind: 'stop', price: '49.60' },
    ]);
  });

  test.each([
    ['why skip ORLN', { kind: 'skip', sym: 'ORLN' }],
    ['why not orlin?', { kind: 'skip', sym: 'ORLN' }],
    ['move the target to 51.20', { kind: 'planEdit', planKind: 't2', price: '51.20' }],
    ['stop trading', { kind: 'pause' }],
    ['should I approve', { kind: 'refuse' }],
    ['perf', { kind: 'screens', screens: ['performance'] }],
    ['agent', { kind: 'screens', screens: ['room', 'studio'] }],
    ['li', { kind: 'help' }],
    ['risk', { kind: 'worst' }],
    ['models', { kind: 'cost' }],
    ['price 9', { kind: 'help' }],
    ['tell me about kite', { kind: 'strategy' }],
    ['why kite', { kind: 'strategy' }],
    ['flatten it', { kind: 'flatten' }],
    // mock quirk kept: "close" contains "lose", so the worst-case test wins
    ['close my position', { kind: 'worst' }],
    ['sell everything', { kind: 'flatten' }],
    ['how am i doing', { kind: 'pnl' }],
    ['move the stop', { kind: 'help' }],
  ] as const)('%s', (q, want) => {
    expect(routeAsk(q, CTX)).toEqual(want);
  });

  test('the price stays the matched substring, never a number', () => {
    const i = routeAsk('Move the stop to 49.6', CTX);
    expect(i.price).toBe('49.6');
    expect(typeof i.price).toBe('string');
    expect(routeAsk('set stop 49.605', CTX).price).toBe('49.60');
  });

  // deviation shell-ask-symbol
  test('the skip branch tests the current run symbol, not a hardcoded KITE', () => {
    expect(routeAsk('why skip KITE', CTX).kind).toBe('strategy');
    expect(routeAsk('why skip KITE', { ...CTX, symbol: 'VLTA' })).toEqual({ kind: 'skip', sym: 'KITE' });
  });

  test('no run symbol: the strategy branch does not swallow everything', () => {
    const ctx = { candidates: CTX.candidates, symbol: '' };
    expect(routeAsk('how am i doing', ctx).kind).toBe('pnl');
    expect(routeAsk('zzzz', ctx).kind).toBe('help');
    expect(routeAsk('zzzz', {}).kind).toBe('help');
  });

  test('a candidate with an empty name never matches every question', () => {
    expect(routeAsk('why so', { symbol: 'KITE', candidates: [{ sym: 'ZZZZ', name: '' }] }).kind).toBe('strategy');
  });
});
