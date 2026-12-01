/**
 * Crew links geometry: a line-for-line port of the reference's `roundPath` and `drawCrewLinks` (Ennead_8). Pure: the
 * caller measures the cards (`useCrewLinks`) and renders the result as JSX (`CrewLinks`). The arithmetic keeps the
 * reference's order of operations so the path strings are identical.
 */
import type { Handoff } from './types';

export type Pt = readonly [number, number];

export interface CrewEdge {
  a: number;
  b: number;
  bar: number;
  label: string;
  detail: string;
  tension: boolean;
  isNew: boolean;
}

export interface NodeRect {
  l: number;
  r: number;
  t: number;
  b: number;
  cx: number;
  cy: number;
}

export interface RouteInput {
  W: number;
  H: number;
  rects: Readonly<Record<string, NodeRect | null | undefined>>;
  edges: readonly CrewEdge[];
  /** the selected role, or null */
  sel: number | null;
  /** prefers-reduced-motion */
  still: boolean;
}

export interface CrewPath {
  d: string;
  cls: string;
  marker: 't' | 'new' | 'n';
  /** draw the animated dot */
  dot: boolean;
}

export interface CrewGeometry {
  W: number;
  H: number;
  paths: CrewPath[];
  chips: { x: number; y: number }[];
}

export const EMPTY_GEOMETRY: CrewGeometry = { W: 0, H: 0, paths: [], chips: [] };

/** The reference's `roundPath`: drops points closer than 0.5px, then rounds each corner by up to `rad`. */
export function roundPath(pts: readonly Pt[], rad: number): string {
  const p = pts.filter((q, i) => !i || Math.abs(q[0] - pts[i - 1]![0]) > 0.5 || Math.abs(q[1] - pts[i - 1]![1]) > 0.5);
  let d = 'M' + p[0]![0] + ' ' + p[0]![1];
  for (let i = 1; i < p.length; i++) {
    const a = p[i - 1]!,
      b = p[i]!,
      c = p[i + 1];
    if (!c) {
      d += ' L' + b[0] + ' ' + b[1];
      break;
    }
    const l1 = Math.hypot(b[0] - a[0], b[1] - a[1]),
      l2 = Math.hypot(c[0] - b[0], c[1] - b[1]),
      r = Math.min(rad, l1 / 2, l2 / 2);
    if (r < 1) {
      d += ' L' + b[0] + ' ' + b[1];
      continue;
    }
    const p1 = [b[0] - ((b[0] - a[0]) / l1) * r, b[1] - ((b[1] - a[1]) / l1) * r],
      p2 = [b[0] + ((c[0] - b[0]) / l2) * r, b[1] + ((c[1] - b[1]) / l2) * r];
    d += ' L' + p1[0] + ' ' + p1[1] + ' Q' + b[0] + ' ' + b[1] + ' ' + p2[0] + ' ' + p2[1];
  }
  return d;
}

/**
 * The handoffs (already filtered to the shown bar) merged per `from>to` for drawing, as `teamMarkup` does: the later
 * handoff of a pair wins, a disagreement sticks, and the newest bar's non-tension edges are "new".
 */
export function crewEdges(all: readonly Handoff[]): CrewEdge[] {
  const latest = all.length ? Math.max(...all.map((e) => e.bar)) : -1;
  const m = new Map<string, Omit<CrewEdge, 'isNew'>>();
  for (const e of all) {
    const k = e.from + '>' + e.to,
      p = m.get(k);
    m.set(k, { a: e.from, b: e.to, bar: e.bar, label: e.label, detail: e.detail ?? '', tension: !!e.tension || !!p?.tension });
  }
  return [...m.values()].map((e) => ({ ...e, isNew: e.bar === latest && !e.tension }));
}

interface Classified extends CrewEdge {
  A: NodeRect;
  B: NodeRect;
  kind: 'same' | 'fwd' | 'far' | 'back';
  sa: 'r' | 'l';
  sb: 'r' | 'l' | 'b';
  ya: number;
  yb: number;
}

/** The reference's `drawCrewLinks`, minus the DOM: classify, reserve ports, route, and style each link. */
export function routeCrew({ W, H, rects, edges, sel, still }: RouteInput): CrewGeometry {
  const R = (role: number) => rects[String(role)] ?? null;
  // 1. classify each handoff and reserve a port on the side of each card it touches
  const E: Classified[] = [];
  for (const e of edges) {
    const a = R(e.a),
      b = R(e.b);
    if (!a || !b) continue;
    const same = Math.abs(a.l - b.l) < 4,
      fwd = a.r < b.l,
      far = !same && !fwd && a.l - b.r > a.r - a.l;
    E.push({
      ...e,
      A: a,
      B: b,
      kind: same ? 'same' : fwd ? 'fwd' : far ? 'far' : 'back',
      sa: same || fwd ? 'r' : 'l',
      sb: same ? 'r' : fwd ? 'l' : far ? 'b' : 'r',
      ya: 0,
      yb: 0,
    });
  }
  const ports: Record<string, { e: Classified; key: 'ya' | 'yb'; other: number; box: NodeRect }[]> = {};
  E.forEach((e) => {
    (
      [
        [e.a, e.sa, e.B.cy, 'ya', e.A],
        [e.b, e.sb, e.A.cy, 'yb', e.B],
      ] as const
    ).forEach(([role, side, other, key, box]) => {
      if (side === 'b') return;
      (ports[role + side] = ports[role + side] || []).push({ e, key, other, box });
    });
  });
  Object.values(ports).forEach((list) => {
    list.sort((x, y) => x.other - y.other);
    list.forEach((p, i) => {
      const y = p.box.cy + (i - (list.length - 1) / 2) * 14;
      p.e[p.key] = Math.max(p.box.t + 12, Math.min(p.box.b - 12, y));
    });
  });
  // 2. route with right-angle connectors that stay in the gaps between columns
  E.sort((a, b) => Number(a.isNew) - Number(b.isNew) || Number(a.tension) - Number(b.tension));
  const paths: CrewPath[] = [];
  const chips: { x: number; y: number }[] = [];
  for (const e of E) {
    const a = e.A,
      b = e.B;
    let pts: Pt[];
    let badge: Pt | undefined;
    if (e.kind === 'fwd') {
      const mx = (a.r + b.l) / 2;
      pts = [
        [a.r, e.ya],
        [mx, e.ya],
        [mx, e.yb],
        [b.l - 2, e.yb],
      ];
    } else if (e.kind === 'back') {
      const mx = (b.r + a.l) / 2 + 9;
      pts = [
        [a.l, e.ya],
        [mx, e.ya],
        [mx, e.yb],
        [b.r + 2, e.yb],
      ];
    } else if (e.kind === 'same') {
      const dd = Math.abs(a.cy - b.cy) > (a.b - a.t) * 1.4 ? 24 : 13,
        x = a.r + dd;
      pts = [
        [a.r, e.ya],
        [x, e.ya],
        [x, e.yb],
        [b.r + 2, e.yb],
      ];
      badge = [x, (e.ya + e.yb) / 2];
    } else {
      const gx = a.l - 28,
        Y = H - 12;
      pts = [
        [a.l, e.ya],
        [gx, e.ya],
        [gx, Y],
        [b.cx, Y],
        [b.cx, b.b + 2],
      ];
    }
    const d = roundPath(pts, 9),
      touch = sel != null && (e.a === sel || e.b === sel),
      k = e.tension ? 't' : e.isNew ? 'new' : 'n',
      show = sel == null || touch;
    paths.push({
      d,
      cls: 'cl ' + (e.tension ? 'tension ' : '') + (e.isNew ? 'new ' : '') + (sel != null ? (touch ? 'sel' : 'dim') : ''),
      marker: k,
      dot: e.isNew && !still && show,
    });
    if (e.tension && show) {
      const m = badge || pts[1]!;
      chips.push({ x: m[0], y: m[1] });
    }
  }
  return { W, H, paths, chips };
}

/** A rounded signature of a geometry, so a re-measure that changes nothing does not re-render. */
export const geometryKey = (g: CrewGeometry): string =>
  g.W + 'x' + g.H + '|' + g.paths.map((p) => p.d + p.cls + p.dot).join('|') + '|' + g.chips.map((c) => c.x + ',' + c.y).join(';');
