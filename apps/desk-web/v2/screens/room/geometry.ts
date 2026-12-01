/** Pure chart geometry for the route chart and the agent lanes. Numbers here are pixels only. */

export interface Frame {
  w: number;
  h: number;
  left: number;
  right: number;
  top: number;
  bottom: number;
  /** bars on the x axis (the whole session, so the route can extend into the future) */
  count: number;
}

/** `gutter` is the left margin: price labels on the chart, agent names in the lanes. */
export function frameFor(width: number, height: number, count: number, gutter = 12, rightPad = 14): Frame {
  const w = Math.max(280, Math.round(width));
  return { w, h: height, left: gutter, right: w - rightPad, top: 30, bottom: height - 26, count: Math.max(1, count) };
}

export const stepOf = (f: Frame): number => (f.right - f.left) / f.count;
export const xOf = (f: Frame, bar: number): number => f.left + (bar + 0.5) * stepOf(f);

/** The bar nearest an x position, clamped to the session. */
export function barAt(f: Frame, x: number): number {
  return Math.max(0, Math.min(f.count - 1, Math.floor((x - f.left) / stepOf(f))));
}

export type Domain = [min: number, max: number];

export function domainOf(values: readonly number[]): Domain {
  const finite = values.filter(Number.isFinite);
  if (!finite.length) return [0, 1];
  const lo = Math.min(...finite);
  const hi = Math.max(...finite);
  const pad = Math.max((hi - lo) * 0.06, 0.05);
  return [lo - pad, hi + pad];
}

export const yOf = (f: Frame, [min, max]: Domain, value: number): number =>
  f.top + ((max - value) / (max - min || 1)) * (f.bottom - f.top);

const STEPS = [0.01, 0.02, 0.05, 0.1, 0.25, 0.5, 1, 2, 5, 10, 25, 50, 100];

/** Round-number ticks, about `want` of them, inside the domain. */
export function ticksOf([min, max]: Domain, want = 4): number[] {
  const raw = (max - min) / want;
  const step = STEPS.find((s) => s >= raw) ?? STEPS[STEPS.length - 1]!;
  const out: number[] = [];
  for (let v = Math.ceil(min / step) * step; v <= max + 1e-9; v += step) out.push(Math.round(v * 100) / 100);
  return out;
}

/** The planned route: an eased curve from the entry to the target at the time limit. */
export function routePath(x0: number, y0: number, x1: number, y1: number): string {
  const dx = x1 - x0;
  const r = (n: number) => Math.round(n * 10) / 10;
  return `M${r(x0)},${r(y0)} C${r(x0 + dx * 0.55)},${r(y0)} ${r(x0 + dx * 0.55)},${r(y1)} ${r(x1)},${r(y1)}`;
}

export type Importance = 'decision' | 'order' | 'observation';

/** Fixed importance ramp: marker radius by what the event is. Decisions outrank orders outrank observations. */
export const IMPORTANCE: Record<Importance, number> = { decision: 8, order: 6, observation: 4 };

export function importanceOf(kind: string): Importance {
  if (kind === 'Decision' || kind === 'Gate') return 'decision';
  if (kind === 'Order' || kind === 'Buy' || kind === 'Sell') return 'order';
  return 'observation';
}

export interface Lane {
  /** bars where this agent finished something */
  done: number[];
  /** a span the agent is working in now */
  working: { from: number; to: number } | null;
  /** a bar the agent is scheduled to act at, from the exit policy */
  next: number | null;
}

export interface LaneInput {
  doneBars: readonly number[];
  /** the role's state from the server */
  state: string;
  end: number;
  /** where a monitoring role starts when it has not reported yet */
  startBar: number | null;
  /** scheduled bar from the plan, if the plan fixes one */
  scheduled: number | null;
}

const ACTIVE_STATES = new Set(['reading', 'evaluating', 'monitoring']);

export function laneOf({ doneBars, state, end, startBar, scheduled }: LaneInput): Lane {
  const done = [...new Set(doneBars)].filter((b) => b <= end).sort((a, b) => a - b);
  const last = done.at(-1);
  const working = ACTIVE_STATES.has(state.toLowerCase()) ? { from: last ?? startBar ?? 0, to: end } : null;
  const next = scheduled !== null && scheduled > (last ?? -1) && (scheduled > end || !done.length) ? scheduled : null;
  return { done, working, next };
}
