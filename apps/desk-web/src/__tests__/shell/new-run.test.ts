import { describe, expect, test } from 'vitest';
import { fixtureFor } from '../../components/NewRunDialog';

describe('new research run: "Market snapshot" resolves per mandate (rulings §13)', () => {
  test('a @5 mandate runs the Target 2 earnings session', () => {
    const m = { runnable_fixtures: ['earnings-session', 'wide-spread-session', 'earnings-session-t2'] as const };
    expect(fixtureFor('Earnings session', { runnable_fixtures: [...m.runnable_fixtures] })).toBe('earnings-session-t2');
    expect(fixtureFor('Wide-spread session', { runnable_fixtures: [...m.runnable_fixtures] })).toBe('wide-spread-session');
  });

  test('a @3 mandate runs the original earnings session', () => {
    expect(fixtureFor('Earnings session', { runnable_fixtures: ['earnings-session', 'wide-spread-session'] })).toBe('earnings-session');
  });

  test('a server without the field, or no mandate: the original earnings session', () => {
    expect(fixtureFor('Earnings session', {})).toBe('earnings-session');
    expect(fixtureFor('Earnings session', undefined)).toBe('earnings-session');
    expect(fixtureFor('Wide-spread session', undefined)).toBe('wide-spread-session');
  });
});
