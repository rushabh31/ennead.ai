import { describe, expect, test } from 'vitest';
import { resolveGridPrice, type GridResolution, type Negotiation } from '../../room/negotiation';
import { fixtureGrid, noTargetGrid } from './grid';

const g = fixtureGrid();
const of = (r: GridResolution | null) => (r && 'exact' in r ? r.exact : r?.nearest);

describe('resolveGridPrice over the 104-point fixture grid', () => {
  test('the grid is the full cross-product', () => {
    expect(g.points).toHaveLength(104);
  });
  test('exact for "49.6" and "49.60", holding the crew target', () => {
    for (const price of ['49.6', '49.60']) {
      const r = resolveGridPrice(g, 'stop', price);
      expect(r && 'exact' in r).toBe(true);
      expect(of(r)).toMatchObject({ stop_trigger: '49.60', target2: '51.10' });
    }
  });
  test('out of bounds names the bound and returns its point', () => {
    expect(resolveGridPrice(g, 'stop', '49.00')).toMatchObject({ reason: 'out_of_bounds', bound: 'min', nearest: { stop_trigger: '49.35' } });
    expect(resolveGridPrice(g, 'stop', '50.40')).toMatchObject({ reason: 'out_of_bounds', bound: 'max', nearest: { stop_trigger: '49.95' } });
    expect(resolveGridPrice(g, 't2', '52')).toMatchObject({ reason: 'out_of_bounds', bound: 'max', nearest: { target2: '51.25' } });
  });
  test('off the grid: the nearest point, a tie goes to the lower price', () => {
    expect(resolveGridPrice(g, 'stop', '49.62')).toMatchObject({ reason: 'off_grid', nearest: { stop_trigger: '49.60' } });
    expect(resolveGridPrice(g, 'stop', '49.64')).toMatchObject({ reason: 'off_grid', nearest: { stop_trigger: '49.65' } });
    expect(resolveGridPrice(g, 'stop', '49.625')).toMatchObject({ reason: 'off_grid', nearest: { stop_trigger: '49.60' } });
    const r = resolveGridPrice(g, 'stop', '49.625');
    expect(r && 'bound' in r ? r.bound : undefined).toBeUndefined();
  });
  test('t2 keeps the current stop (the draft, else the crew)', () => {
    expect(of(resolveGridPrice(g, 't2', '51.2'))).toMatchObject({ stop_trigger: '49.50', target2: '51.20' });
    const neg = { options: g, draft: { stop: '49.70', target2: '51.10' } } as unknown as Negotiation;
    expect(of(resolveGridPrice(neg, 't2', '51.2'))).toMatchObject({ stop_trigger: '49.70', target2: '51.20' });
    expect(of(resolveGridPrice(neg, 'stop', '49.4'))).toMatchObject({ stop_trigger: '49.40', target2: '51.10' });
  });
  test('null: no grid, no second target, not a decimal', () => {
    expect(resolveGridPrice({ options: null, draft: null } as unknown as Negotiation, 'stop', '49.60')).toBeNull();
    expect(resolveGridPrice(noTargetGrid(), 't2', '51.10')).toBeNull();
    expect(resolveGridPrice(g, 'stop', 'forty-nine')).toBeNull();
    expect(resolveGridPrice(g, 'stop', '$49.60')).toBeNull();
  });
  test('a grid without Target 2 resolves stops', () => {
    expect(of(resolveGridPrice(noTargetGrid(), 'stop', '49.55'))).toMatchObject({ stop_trigger: '49.55', target2: null });
  });
});
