/** Pixel geometry of the trade chart and the lanes (the mock's `xp`, `yp`, `pc`). Number() is for drawing only. */

/** slots across the plot: 24 candles and room for the plan to run out to the right */
export const N = 32;

export const pc = (v: number): string => v.toFixed(3) + '%';
export const xp = (i: number): number => ((i + 0.5) / N) * 100;
/** `xp` for a chart of `n` slots (a Market run with more bars than the fixture) */
export const xpFor =
  (n: number) =>
  (i: number): number =>
    ((i + 0.5) / n) * 100;
/** the time-axis ticks: every 5 slots for the fixture's 32, sparser for longer runs (about 7 labels) */
export const axisTicks = (n: number): number[] => {
  const step = n <= 32 ? 5 : Math.ceil(n / 7 / 5) * 5;
  const out: number[] = [];
  for (let i = 0; i < n - 1; i += step) out.push(i);
  return out;
};

const PMAX = 51.3;
const PMIN = 49.3;

export interface Scale {
  max: number;
  min: number;
  yp: (price: number) => number;
  /** gridline prices: every 0.25 strictly inside the range */
  grid: number[];
}

/** The mock's fixed 49.30 to 51.30 range, widened in 0.25 steps when a price would leave it. */
export function scaleFor(prices: readonly number[]): Scale {
  const lo = Math.min(...prices);
  const hi = Math.max(...prices);
  let max = PMAX;
  let min = PMIN;
  if (Number.isFinite(hi) && hi > PMAX - 0.03) max = Math.ceil((hi + 0.03) * 4) / 4 + 0.05;
  if (Number.isFinite(lo) && lo < PMIN + 0.03) min = Math.floor((lo - 0.03) * 4) / 4 - 0.05;
  const grid: number[] = [];
  for (let p = Math.ceil((min + 1e-9) * 4) / 4; p < max; p += 0.25) grid.push(p);
  return { max, min, yp: (p) => ((max - p) / (max - min)) * 100, grid };
}
