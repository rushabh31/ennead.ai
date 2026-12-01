/**
 * Crew links geometry against the reference itself: `roundPath` and `drawCrewLinks` are evaluated in the Ennead_8 mock
 * (shared jsdom loader) on hand-made card rects, and the port must produce the same path strings, classes, markers,
 * dots and chips.
 */
import { afterAll, beforeAll, describe, expect, test } from 'vitest';
import { ennead, type EnneadPage } from '../../ennead-ref';
import { crewEdges, roundPath, routeCrew, type CrewEdge, type NodeRect, type Pt } from '../../../room/views/crewRoute';
import type { Handoff } from '../../../room/views/types';

let page: EnneadPage;
const evalRef = <T>(code: string): T => (page.dom.window as unknown as { eval(c: string): T }).eval(code);

beforeAll(async () => {
  page = await ennead({ route: 'room' });
  await page.act('roomView', 'team');
}, 30_000);
afterAll(() => page?.close());

const POINT_SETS: Pt[][] = [
  // straight
  [
    [0, 10],
    [120, 10],
  ],
  // L
  [
    [10, 10],
    [80, 10],
    [80, 90],
  ],
  // Z (forward route)
  [
    [200, 40.5],
    [220, 40.5],
    [220, 133],
    [238, 133],
  ],
  // de-dup: a repeated and a near-repeated point
  [
    [0, 0],
    [0.2, 0.3],
    [50, 0],
    [50, 0],
    [50, 60],
  ],
  // tiny corner: segments shorter than 2px round to a plain line
  [
    [0, 0],
    [1.5, 0],
    [1.5, 1.5],
    [40, 1.5],
  ],
  // far route through the gutter
  [
    [900, 60],
    [872, 60],
    [872, 348],
    [550, 348],
    [550, 222],
  ],
];

describe('roundPath', () => {
  test.each(POINT_SETS.map((p, i) => [i, p] as const))('point set %i matches the reference', (_, pts) => {
    const ref = evalRef<string>(`roundPath(${JSON.stringify(pts)}, 9)`);
    expect(roundPath(pts, 9)).toBe(ref);
  });
});

// five columns, 180px cards, 40px gaps; rows 100px apart, cards 80px high
const COL: Record<number, [number, number]> = { 0: [0, 0], 1: [1, 0], 2: [1, 1], 3: [1, 2], 4: [2, 0], 5: [2, 1], 6: [2, 2], '-2': [3, 0], '-1': [3, 1], 7: [4, 0], 8: [4, 1] };
const rectOf = (role: number): NodeRect => {
  const [c, row] = COL[role]!;
  const l = 20 + c * 220,
    t = 40 + row * 100;
  return { l, r: l + 180, t, b: t + 80, cx: l + 90, cy: t + 40 };
};
const RECTS = Object.fromEntries(Object.keys(COL).map((k) => [k, rectOf(Number(k))]));
const W = 1100,
  H = 360;

const h = (from: number, to: number, bar: number, label: string, tension = false): Handoff => ({
  seq: bar * 10 + from,
  bar,
  from,
  to,
  label,
  detail: label,
  tension,
  event_id: 'e' + bar,
});
const HANDOFFS: Handoff[] = [
  h(0, 1, 3, 'Verify the release'),
  h(0, 2, 5, 'Check liquidity'),
  h(0, 3, 6, 'Size the downside'),
  h(1, 4, 7, 'One release'),
  h(2, 4, 7, 'Spread'),
  h(3, 4, 7, 'Edge'),
  h(4, 6, 8, 'Strategy'),
  h(5, 6, 9, 'Gap risk', true),
  h(6, -2, 10, 'Asks for your call'),
  h(-2, -1, 11, 'You approved'),
  h(-1, 7, 13, 'Filled'),
  h(7, -1, 19, 'Sell 25'),
  h(7, 6, 20, 'Revise the plan'),
  h(5, 6, 20, 'Stop too tight', true),
  h(7, 8, 22, 'Same column'),
  h(-1, 8, 23, 'Reconcile'),
];

/** run the reference's drawCrewLinks on the same rects and edges */
function refDraw(edges: CrewEdge[], sel: number | null, still = false) {
  const doc = page.document;
  const box = doc.querySelector<HTMLElement>('#cflow')!;
  const rect = (r: NodeRect) => ({ left: r.l, right: r.r, top: r.t, bottom: r.b, width: r.r - r.l, height: r.b - r.t, x: r.l, y: r.t });
  box.getBoundingClientRect = () => ({ left: 0, right: W, top: 0, bottom: H, width: W, height: H, x: 0, y: 0 }) as DOMRect;
  Object.defineProperty(box, 'offsetWidth', { configurable: true, value: W });
  Object.defineProperty(box, 'offsetHeight', { configurable: true, value: H });
  for (const [role, r] of Object.entries(RECTS)) {
    const el = box.querySelector<HTMLElement>(`[data-node="${role}"]`);
    if (el) el.getBoundingClientRect = () => rect(r) as DOMRect;
  }
  const win = page.dom.window as unknown as { matchMedia: unknown };
  const mm = win.matchMedia;
  win.matchMedia = () => ({ matches: still });
  evalRef(`crewEdges = ${JSON.stringify(edges)}; teamSel = ${JSON.stringify(sel)}; drawCrewLinks();`);
  win.matchMedia = mm;
  const svg = box.querySelector('svg.clinks')!;
  return {
    paths: [...svg.querySelectorAll('path.cl, path[class^="cl"]')].map((p) => ({
      d: p.getAttribute('d'),
      cls: p.getAttribute('class'),
      marker: p.getAttribute('marker-end'),
    })),
    dots: svg.querySelectorAll('circle.cdot').length,
    dotPaths: [...svg.querySelectorAll('circle.cdot animateMotion')].map((m) => m.getAttribute('path')),
    chips: [...doc.querySelectorAll<HTMLElement>('#cchips .cchip')].map((c) => (c.getAttribute('style') ?? '').match(/-?[\d.]+/g)!.map(Number)),
    markers: [...svg.querySelectorAll('marker')].map((m) => m.id),
  };
}

function appDraw(edges: CrewEdge[], sel: number | null, still = false) {
  const g = routeCrew({ W, H, rects: RECTS, edges, sel, still });
  return {
    paths: g.paths.map((p) => ({ d: p.d, cls: p.cls, marker: `url(#cm-${p.marker})` })),
    dots: g.paths.filter((p) => p.dot).length,
    dotPaths: g.paths.filter((p) => p.dot).map((p) => p.d),
    chips: g.chips.map((c) => [c.x, c.y]),
  };
}

describe('crewEdges', () => {
  test('merges per from>to, keeps the later label, disagreement sticks, newest non-tension bar is new', () => {
    const e = crewEdges(HANDOFFS);
    const gap = e.find((x) => x.a === 5 && x.b === 6)!;
    expect(gap).toMatchObject({ label: 'Stop too tight', bar: 20, tension: true, isNew: false });
    expect(e.filter((x) => x.isNew).map((x) => [x.a, x.b])).toEqual([[-1, 8]]);
    // first insertion order is kept
    expect(e.slice(0, 3).map((x) => x.label)).toEqual(['Verify the release', 'Check liquidity', 'Size the downside']);
    expect(crewEdges([])).toEqual([]);
  });
});

describe('routeCrew equals the reference drawCrewLinks', () => {
  const edges = crewEdges(HANDOFFS);
  test('none selected: classification, ports, routes, draw order, classes, markers, dot and chips', () => {
    const ref = refDraw(edges, null);
    expect(ref.markers).toEqual(['cm-n', 'cm-new', 'cm-t']);
    const ref2 = ref;
    const app = appDraw(edges, null);
    expect(app.paths).toEqual(ref2.paths);
    expect(app.dots).toBe(1);
    expect(app.dotPaths).toEqual(ref2.dotPaths);
    expect(app.chips).toEqual(ref2.chips);
    expect(app.chips.length).toBe(1);
    // every kind of route is exercised: fwd, back (7→-1), same (5→6, 7→8) and far (7→6)
    expect(app.paths.length).toBe(edges.length);
  });
  test('selected Challenger: touching links are sel, others dim; chips and dot only on shown links', () => {
    const ref = refDraw(edges, 5);
    const app = appDraw(edges, 5);
    expect(app.paths).toEqual(ref.paths);
    expect(app.dots).toBe(ref.dots);
    expect(app.dots).toBe(0);
    expect(app.chips).toEqual(ref.chips);
    expect(app.paths.filter((p) => p.cls.endsWith('sel')).length).toBe(1);
  });
  test('reduced motion: no animated dot', () => {
    const ref = refDraw(edges, null, true);
    const app = appDraw(edges, null, true);
    expect(ref.dots).toBe(0);
    expect(app.dots).toBe(0);
    expect(app.paths).toEqual(ref.paths);
  });
  test('ports spread 14px around the centre and clamp to the card', () => {
    // four links into the Selector's left side spread around cy=80, clamped to [52, 108]
    const many = crewEdges([h(1, 4, 1, 'a'), h(2, 4, 1, 'b'), h(3, 4, 1, 'c'), h(0, 4, 1, 'd'), h(-1, 4, 1, 'e'), h(5, 4, 1, 'f')]);
    const app = appDraw(many, null);
    const ref = refDraw(many, null);
    expect(app.paths).toEqual(ref.paths);
  });
  test('an edge whose card is missing is skipped', () => {
    const g = routeCrew({ W, H, rects: { 0: RECTS[0] }, edges: crewEdges([h(0, 1, 1, 'x')]), sel: null, still: false });
    expect(g.paths).toEqual([]);
  });
});
