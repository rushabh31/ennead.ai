import { describe, expect, it } from 'vitest';
import { barAt, domainOf, frameFor, IMPORTANCE, importanceOf, laneOf, routePath, stepOf, ticksOf, xOf, yOf } from './geometry';
import { fmt2, parseDec } from './dec';
import { lineForm, positionAt, termsOf, type FillEvent, type Levels } from './plan';

const f = frameFor(900, 340, 24, 112);

describe('frame', () => {
  it('places bars across the whole session and maps x back to bars', () => {
    expect(xOf(f, 0)).toBeCloseTo(f.left + stepOf(f) / 2);
    expect(xOf(f, 23)).toBeLessThan(f.right);
    for (const bar of [0, 5, 23]) expect(barAt(f, xOf(f, bar))).toBe(bar);
    expect(barAt(f, -50)).toBe(0);
    expect(barAt(f, 5000)).toBe(23);
  });
  it('maps higher prices higher up', () => {
    const d = domainOf([49.5, 50.8]);
    expect(yOf(f, d, 50.8)).toBeLessThan(yOf(f, d, 49.5));
    expect(d[0]).toBeLessThan(49.5);
  });
  it('ticks are round and inside the domain', () => {
    const t = ticksOf([49.4, 50.9]);
    expect(t.length).toBeGreaterThan(2);
    expect(t.every((v) => v >= 49.4 && v <= 50.9)).toBe(true);
  });
  it('draws a route between its ends', () => {
    expect(routePath(10, 100, 200, 20)).toMatch(/^M10,100 C.* 200,20$/);
  });
});

describe('importance ramp', () => {
  it('ranks decision above order above observation', () => {
    expect(IMPORTANCE.decision).toBeGreaterThan(IMPORTANCE.order);
    expect(IMPORTANCE.order).toBeGreaterThan(IMPORTANCE.observation);
    expect(importanceOf('Decision')).toBe('decision');
    expect(importanceOf('Buy')).toBe('order');
    expect(importanceOf('Observe')).toBe('observation');
  });
});

describe('lanes', () => {
  it('shows finished work, current work and a scheduled next', () => {
    expect(laneOf({ doneBars: [4, 4, 9], state: 'complete', end: 12, startBar: null, scheduled: null })).toEqual({ done: [4, 9], working: null, next: null });
    expect(laneOf({ doneBars: [], state: 'monitoring', end: 14, startBar: 13, scheduled: 23 })).toEqual({ done: [], working: { from: 13, to: 14 }, next: 23 });
  });
  it('hides events past the visible bar', () => {
    expect(laneOf({ doneBars: [20], state: 'queued', end: 12, startBar: null, scheduled: null }).done).toEqual([]);
  });
});

describe('decimals (prices only)', () => {
  it('rounds half to even and parses exactly', () => {
    expect(fmt2(parseDec('0.125')!)).toBe('0.12');
    expect(fmt2(parseDec('0.135')!)).toBe('0.14');
    expect(fmt2(parseDec('-0.5')!)).toBe('-0.50');
    expect(parseDec('abc')).toBeNull();
  });
});

const ev = (bar: number, qty: number, price: string): FillEvent => ({ seq: bar, bar, role: -1, kind: qty > 0 ? 'Buy' : 'Sell', title: '', detail: '', qty, price });
const levels: Levels = {
  form: 'solid', stop: '49.50', limit: '50.05', quantity: 40, target: '50.75', targetQty: 25, trail: '50.60',
  timeBar: 23, reviewAfter: 2, decidedBar: 10, strategy: null, scoreBp: null, runnerUp: null, digest: null,
  plannedLoss: '24.80', stressLoss: '46.60', stressExit: '48.90',
};

describe('plan terms (server values and plain levels, no computed dollars)', () => {
  it('states the schedule as terms and the diversion as the server sent it', () => {
    const t = termsOf(levels);
    expect(t.schedule[0]).toBe('Sell 25 at $50.75');
    expect(t.schedule[1]).toContain('$50.60');
    expect(t.plannedLoss).toBe('24.80');
    expect(t.stress).toEqual({ exit: '48.90', loss: '46.60' });
  });
  it('counts shares from fills', () => {
    const fills = [ev(12, 16, '50.00'), ev(13, 24, '50.05'), ev(20, -25, '50.80')];
    expect(positionAt(fills, 13)).toEqual({ held: 40, bought: 40, sold: 0 });
    expect(positionAt(fills, 20)).toEqual({ held: 15, bought: 40, sold: 25 });
  });
  it('line form follows decision status, never colour', () => {
    expect(lineForm('pending_approval')).toBe('dashed');
    expect(lineForm('approved')).toBe('solid');
    expect(lineForm('superseded')).toBe('ghost');
    expect(lineForm('declined')).toBe('struck');
    expect(lineForm(undefined)).toBe('none');
  });
});
