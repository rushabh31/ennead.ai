/**
 * The route chart: candles are the actual track (cyan), the plan is the flight route (amber), the
 * stop is the diversion (red), and the time limit is the arrival deadline. The agent lanes below
 * share the same time axis. Drawn in SVG at 1:1 pixels; every rule is one device pixel.
 */
import { useLayoutEffect, useRef, useState } from 'react';
import type { NumericBar, TapeEvent } from '../../../src/room/model';
import { clockAt } from '../../../src/ui/format';
import {
  barAt, domainOf, frameFor, IMPORTANCE, importanceOf, routePath, stepOf, ticksOf, xOf, yOf,
  type Frame,
} from './geometry';
import { formWord, usd, type FillEvent, type Levels, type Position } from './plan';
import { WORD, type RoleView } from './roles';

export function useWidth<T extends HTMLElement>() {
  const ref = useRef<T>(null);
  const [width, setWidth] = useState(0);
  useLayoutEffect(() => {
    const node = ref.current;
    if (!node) return;
    setWidth(node.clientWidth);
    const observer = new ResizeObserver(() => setWidth(node.clientWidth));
    observer.observe(node);
    return () => observer.disconnect();
  }, []);
  return [ref, width] as const;
}

export interface ChartProps {
  symbol: string;
  bars: NumericBar[];
  /** bars on the x axis */
  count: number;
  /** events up to the last visible bar */
  events: TapeEvent[];
  fills: FillEvent[];
  end: number;
  selected: number;
  hover: number | null;
  filter: number | null;
  levels: Levels;
  position: Position;
  /** the server's planned loss at the stop */
  stopLoss: string | null;
  live: boolean;
  closed: boolean;
  lanes: RoleView[];
  onBar: (bar: number) => void;
}

const num = (v: string | null) => (v === null ? NaN : Number(v));
const GUTTER = 112; // shared by the chart and the lanes so both read on one time axis
const LANE_H = 14;

function Diamond({ x, y, r }: { x: number; y: number; r: number }) {
  return <path d={`M${x},${y - r}L${x + r},${y}L${x},${y + r}L${x - r},${y}Z`} className="rm-mk rm-mk-decision" />;
}

function Marker({ e, x, y }: { e: TapeEvent; x: number; y: number }) {
  const tier = importanceOf(e.kind);
  const r = IMPORTANCE[tier];
  const title = `${clockAt(e.bar)} · ${e.title}`;
  let shape;
  if (tier === 'decision') shape = <Diamond x={x} y={y} r={r} />;
  else if (e.kind === 'Buy') shape = <path d={`M${x},${y - r}L${x + r},${y + r * 0.8}L${x - r},${y + r * 0.8}Z`} className="rm-mk rm-mk-fill" />;
  else if (e.kind === 'Sell') shape = <path d={`M${x},${y + r}L${x + r},${y - r * 0.8}L${x - r},${y - r * 0.8}Z`} className="rm-mk rm-mk-fill" />;
  else if (tier === 'order') shape = <rect x={x - r * 0.8} y={y - r * 0.8} width={r * 1.6} height={r * 1.6} className="rm-mk rm-mk-order" />;
  else shape = <circle cx={x} cy={y} r={r} className="rm-mk rm-mk-observe" />;
  return (
    <g>
      <title>{title}</title>
      {shape}
    </g>
  );
}

export function RouteChart(p: ChartProps) {
  const [ref, width] = useWidth<HTMLDivElement>();
  const phone = width > 0 && width < 560;
  const height = phone ? 240 : 300;
  const rightPad = phone ? 14 : 96; // desktop keeps a margin so the target label sits beside its ring
  const f = frameFor(width || 600, height, p.count, phone ? 48 : GUTTER, rightPad);
  const step = stepOf(f);
  const known = p.bars.slice(0, p.end + 1);
  const { levels } = p;
  const entryFill = p.fills[0];

  // the domain holds every real level so the plan is always on the chart
  const dom = domainOf([...known.flatMap((b) => [b.low, b.high]), num(levels.stop), num(levels.target), num(levels.limit)]);
  const y = (v: number) => yOf(f, dom, v);
  const timeX = levels.timeBar !== null ? xOf(f, Math.min(levels.timeBar, p.count - 1)) : null;
  const dim = levels.form === 'ghost' ? 0.38 : 1;
  const struck = levels.form === 'struck';

  // the route starts at the first fill, or at the proposal's limit before there is one
  const entry =
    entryFill && Number.isFinite(num(entryFill.price))
      ? { x: xOf(f, entryFill.bar), y: y(num(entryFill.price)) }
      : levels.limit && levels.decidedBar !== null
        ? { x: xOf(f, levels.decidedBar), y: y(num(levels.limit)) }
        : null;
  const flat = p.position.bought > 0 && p.position.held === 0;
  const hasRoute = !!(entry && levels.target && timeX !== null && levels.form !== 'none');
  const stopFrom = entry ? entry.x : xOf(f, p.end);
  const hasStop = !!(levels.stop && levels.form !== 'none' && !flat);
  const routeForm = levels.form === 'dashed' ? 'dashed' : 'solid';

  const lastBar = known[known.length - 1];
  const close = known.map((b, i) => `${i ? 'L' : 'M'}${xOf(f, i).toFixed(1)},${y(b.close).toFixed(1)}`).join('');
  const hot = p.hover ?? p.filter;

  // markers: fills sit at their price, everything else above the candle it happened on
  const stack = new Map<number, number>();
  const marks = p.events.map((e) => {
    const isFill = (e.kind === 'Buy' || e.kind === 'Sell') && Number.isFinite(num((e as FillEvent).price));
    const bar = known[e.bar];
    if (!bar) return null;
    let my: number;
    if (isFill) my = y(num((e as FillEvent).price));
    else {
      const n = stack.get(e.bar) ?? 0;
      stack.set(e.bar, n + 1);
      my = y(bar.high) - 13 - n * 15;
    }
    return { e, x: xOf(f, e.bar), y: Math.max(my, 12) };
  });

  // Target label: on desktop it sits in the right margin beside its ring. On a phone it tries
  // above the ring, then below, then further out, and takes the first spot that touches no marker
  // and no candle, so it never collides with either.
  const targetY = levels.target ? y(num(levels.target)) : 0;
  const targetText = levels.target ? `Target ${usd(levels.target)}` : '';
  const labelW = targetText.length * 7 + 6;
  const beside = !phone;
  const hitsAt = (lx: number, ly: number) =>
    marks.some((m) => m && m.x > lx - 9 && m.x < lx + labelW + 9 && Math.abs(m.y - (ly - 4)) < IMPORTANCE.decision + 9) ||
    known.some((b, i) => xOf(f, i) > lx - 3 && xOf(f, i) < lx + labelW + 3 && y(b.high) < ly + 3 && y(b.low) > ly - 13);
  // phone: scan vertical offsets, then slide left, for the first clear spot (never under the time-limit label)
  let spot = { x: (timeX ?? 0) - 12 - labelW, y: targetY - 9 };
  if (!beside) {
    const found = [-9, 19, -26, 36, -43, 53].flatMap((dy) => [0, 24, 48, 72, 96].map((dx) => ({ x: (timeX ?? 0) - 12 - labelW - dx, y: targetY + dy })))
      .find((c) => c.y > 28 && c.y < f.bottom - 4 && c.x > f.left && !hitsAt(c.x, c.y));
    if (found) spot = found;
  }
  const labelX = beside ? (timeX ?? 0) + 12 : spot.x + labelW;
  const targetLabelY = beside ? targetY + 4 : spot.y;

  const timeTicks = [0, 6, 12, 18, p.count - 1];
  const lanesH = p.lanes.length * LANE_H + 8;
  const loss = p.stopLoss;
  const lossText = loss ? ` · planned loss ${usd(loss)}` : '';

  return (
    <div ref={ref} className="rm-chartbox">
      {width ? (
        <>
          <svg
            className="rm-svg"
            width={f.w}
            height={f.h}
            viewBox={`0 0 ${f.w} ${f.h}`}
            role="img"
            aria-label={`${p.symbol} one-minute candles through ${clockAt(p.end)} Eastern, with the planned route, stop and time limit. Use the candle slider to step through bars.`}
          >
            {ticksOf(dom).map((t) => (
              <g key={t}>
                <line className="rm-rule rm-gl" x1={f.left} x2={f.right} y1={y(t)} y2={y(t)} />
                <text className="rm-axis" x={f.left - 8} y={y(t) + 4} textAnchor="end">
                  {t.toFixed(2)}
                </text>
              </g>
            ))}
            {timeTicks.map((b, i) => (
              <text key={b} className="rm-axis" x={xOf(f, b)} y={f.h - 8} textAnchor={i === 0 ? 'start' : i === timeTicks.length - 1 ? 'end' : 'middle'}>
                {clockAt(b)}
              </text>
            ))}

            {hot !== null ? <rect className="rm-band" x={xOf(f, hot) - step / 2} y={f.top - 14} width={step} height={f.bottom - f.top + 14} /> : null}
            <rect className="rm-band rm-band-sel" x={xOf(f, p.selected) - step / 2} y={f.top - 14} width={step} height={f.bottom - f.top + 14} />

            {timeX !== null && levels.form !== 'none' ? (
              <g opacity={dim}>
                <line className="rm-rule rm-limit" x1={timeX} x2={timeX} y1={f.top - 14} y2={f.bottom} />
                <text className="rm-note rm-note-plan" x={timeX - 6} y={f.top - 18} textAnchor="end">
                  Time limit {clockAt(Math.min(levels.timeBar!, p.count - 1))}
                </text>
              </g>
            ) : null}

            {known.map((b, i) => {
              const cx = xOf(f, i);
              const up = b.close >= b.open;
              const top = y(Math.max(b.open, b.close));
              return (
                <g key={i} className={up ? 'rm-up' : 'rm-down'}>
                  <line className="rm-rule rm-wick" x1={cx} x2={cx} y1={y(b.high)} y2={y(b.low)} />
                  <rect className="rm-body" x={cx - step * 0.3} y={top} width={step * 0.6} height={Math.max(1.5, y(Math.min(b.open, b.close)) - top)} />
                </g>
              );
            })}
            {known.length > 1 ? <path className="rm-track" d={close} /> : null}

            {hasStop ? (
              <g opacity={dim} className={struck ? 'rm-struck' : undefined}>
                <line className="rm-rule rm-stop" x1={stopFrom} x2={f.right} y1={y(num(levels.stop))} y2={y(num(levels.stop))} />
                <text className="rm-note rm-note-loss" x={f.right - 4} y={y(num(levels.stop)) - 6} textAnchor="end">
                  {`Stop ${usd(levels.stop!)}${lossText}`}
                </text>
              </g>
            ) : null}

            {hasRoute && entry ? (
              <g opacity={dim} className={struck ? 'rm-struck' : undefined} data-form={routeForm}>
                <path className={`rm-route rm-route-${routeForm}`} d={routePath(entry.x, entry.y, timeX!, y(num(levels.target)))} />
                <circle className="rm-target" cx={timeX!} cy={y(num(levels.target))} r={6} />
                <text className="rm-note rm-note-plan" x={labelX} y={targetLabelY} textAnchor={beside ? 'start' : 'end'}>
                  {targetText}
                </text>
                {struck ? (
                  <g className="rm-cross">
                    <line className="rm-rule" x1={(entry.x + timeX!) / 2 - 6} x2={(entry.x + timeX!) / 2 + 6} y1={(entry.y + y(num(levels.target))) / 2 - 6} y2={(entry.y + y(num(levels.target))) / 2 + 6} />
                    <line className="rm-rule" x1={(entry.x + timeX!) / 2 - 6} x2={(entry.x + timeX!) / 2 + 6} y1={(entry.y + y(num(levels.target))) / 2 + 6} y2={(entry.y + y(num(levels.target))) / 2 - 6} />
                  </g>
                ) : null}
              </g>
            ) : null}

            {marks.map((m) => (m ? <Marker key={m.e.seq} e={m.e} x={m.x} y={m.y} /> : null))}

            {lastBar ? (
              <g>
                {p.live ? <circle className="rm-pulse" cx={xOf(f, p.end)} cy={y(lastBar.close)} r={12} /> : null}
                <circle className="rm-live" cx={xOf(f, p.end)} cy={y(lastBar.close)} r={5} />
              </g>
            ) : null}

            {known.map((_, i) => (
              <rect key={i} className="rm-hit" x={xOf(f, i) - step / 2} y={0} width={step} height={f.bottom} onClick={() => p.onBar(i)} tabIndex={-1}>
                <title>{`${clockAt(i)} ET · click to filter commentary`}</title>
              </rect>
            ))}
          </svg>

          {phone ? null : <Lanes f={frameFor(f.w, lanesH, p.count, GUTTER, rightPad)} h={lanesH} lanes={p.lanes} end={p.end} hot={hot} selected={p.selected} timeX={timeX === null ? null : (frame) => xOf(frame, Math.min(levels.timeBar!, p.count - 1))} />}
        </>
      ) : null}
      <p className="rm-legend" aria-hidden="true">
        <span>
          <i className="rm-key rm-key-live" /> Actual track
        </span>
        <span>
          <i className="rm-key rm-key-plan" /> Planned route · {formWord(levels.form, p.closed)}
        </span>
        <span>
          <i className="rm-key rm-key-stop" /> Diversion at the stop
        </span>
      </p>
    </div>
  );
}

function Lanes({
  f, h, lanes, end, hot, selected, timeX,
}: {
  f: Frame;
  h: number;
  lanes: RoleView[];
  end: number;
  hot: number | null;
  selected: number;
  timeX: ((f: Frame) => number) | null;
}) {
  const step = stepOf(f);
  return (
    <svg className="rm-svg rm-lanes" width={f.w} height={h} viewBox={`0 0 ${f.w} ${h}`} role="img" aria-label="Agent lanes: when each agent finished work, who is working now, and what is scheduled next.">
      {hot !== null ? <rect className="rm-band" x={xOf(f, hot) - step / 2} y={0} width={step} height={h} /> : null}
      <rect className="rm-band rm-band-sel" x={xOf(f, selected) - step / 2} y={0} width={step} height={h} />
      {timeX ? <line className="rm-rule rm-limit" x1={timeX(f)} x2={timeX(f)} y1={0} y2={h} /> : null}
      {lanes.map((r, i) => {
        const cy = i * LANE_H + LANE_H / 2 + 2;
        return (
          <g key={r.index}>
            <title>{`${r.name}: ${WORD[r.status]}`}</title>
            <text className="rm-lane-name" x={f.left - 10} y={cy + 4} textAnchor="end">
              {r.name}
            </text>
            <line className="rm-rule rm-gl" x1={f.left} x2={f.right} y1={cy} y2={cy} />
            {r.lane.working ? (
              <rect className="rm-work" x={xOf(f, r.lane.working.from)} y={cy - 3} width={Math.max(8, xOf(f, r.lane.working.to) - xOf(f, r.lane.working.from))} height={6} rx={3} />
            ) : null}
            {r.lane.done.map((b) => (
              <circle key={b} className="rm-done" cx={xOf(f, b)} cy={cy} r={3.5} />
            ))}
            {r.lane.next !== null ? <circle className="rm-next" cx={xOf(f, r.lane.next)} cy={cy} r={4.5} /> : null}
          </g>
        );
      })}
    </svg>
  );
}

export { barAt };
