/** The phases bar (mock `phasesMarkup`) and the "Who is doing what" lanes (mock `lanesMarkup`). */
import type { CSSProperties } from 'react';
import { AGlyph, agentColor } from '../ui/primitives';
import { useTheme } from '../theme';
import { clockLabel, type Lane, type Phase } from './data';
import { N as FIXTURE_SLOTS, pc, xpFor } from './geometry';

export function Phases({
  phases,
  sh,
  known,
  onPhase,
  slots: N = FIXTURE_SLOTS,
  label = clockLabel,
}: {
  phases: Phase[];
  sh: number;
  known: number;
  onPhase: (bar: number) => void;
  /** slots across the chart (RoomData.slots) */
  slots?: number;
  /** clock label of a bar (RoomData.label) */
  label?: (bar: number) => string;
}) {
  return (
    <div className="phases" role="group" aria-label="Trade phases">
      {phases.map(({ start: a, end: b, name, started }) => {
        const prog = Math.max(0, Math.min(1, (sh + 1 - a) / (b - a)));
        const cls = sh >= b ? 'done' : sh >= a ? 'cur' : '';
        return (
          <button
            key={name + a}
            type="button"
            className={'phase ' + cls}
            data-do="phase"
            data-arg={String(a)}
            disabled={!started || a > known}
            style={{ left: pc((a / N) * 100), width: pc(((b - a) / N) * 100) }}
            aria-label={`${name} phase, starts ${label(a)}`}
            onClick={() => onPhase(a)}
          >
            <span>
              <i style={{ width: prog * 100 + '%' }} />
            </span>
            <b>{name}</b>
          </button>
        );
      })}
    </div>
  );
}

export const LANE_WORD = {
  think: 'thinking',
  tool: 'using a tool',
  wait: 'waiting for you',
  answer: 'answered',
  done: 'done',
  idle: 'on watch',
  queued: 'queued',
} as const;
type LaneState = keyof typeof LANE_WORD;

export function Lanes({
  lanes,
  sh,
  filter,
  hover,
  slots: N = FIXTURE_SLOTS,
  last = 23,
}: {
  lanes: Lane[];
  sh: number;
  filter: number | null;
  hover: number | null;
  /** slots across the chart (RoomData.slots) */
  slots?: number;
  /** the last bar position of the run (the cursor stops there) */
  last?: number;
}) {
  useTheme();
  const xp = xpFor(N);
  const lim = sh + 1;
  const H = 22;
  const rows = lanes.map((l, ri) => {
    const first = l.segs.length ? l.segs[0]!.start : null;
    let st: LaneState = first !== null && sh >= first ? (sh >= l.done ? 'done' : 'idle') : 'queued';
    const bars: { cls: string; left: number; width: number }[] = [];
    if (first !== null && first <= sh) {
      const ie = Math.min(l.done, lim);
      if (ie > first)
        bars.push({
          cls: 'lb-idle',
          left: (first / N) * 100,
          width: ((ie - first) / N) * 100,
        });
      if (l.done < lim)
        bars.push({
          cls: 'lb-done',
          left: (l.done / N) * 100,
          width: ((lim - l.done) / N) * 100,
        });
    }
    l.segs.forEach((s) => {
      if (s.start > sh) return;
      const e = Math.min(s.end, lim);
      bars.push({
        cls: 'lb-' + s.kind,
        left: (s.start / N) * 100 + 0.15,
        width: Math.max(0.9, ((e - s.start) / N) * 100 - 0.3),
      });
      if (sh >= s.start && sh < s.end) st = s.kind;
    });
    return { top: ri * H, bars, st, l };
  });
  return (
    <div className="lanes" style={{ height: lanes.length * H + 12 }}>
      <div className="lplot">
        {filter !== null && filter <= sh ? (
          <i className="band band-f" style={{ left: pc((filter / N) * 100) }} />
        ) : null}
        <i
          className="band"
          id="laneBand"
          hidden={hover === null}
          style={hover === null ? undefined : { left: (hover / N) * 100 + '%' }}
        />
        {rows.map((x) => (
          <div key={x.l.role} className="lrow" style={{ top: x.top, '--c': agentColor(x.l.role) } as CSSProperties}>
            {x.bars.map((b, i) => (
              <i key={i} className={'lbar ' + b.cls} style={{ left: pc(b.left), width: pc(b.width) }} />
            ))}
          </div>
        ))}
        <i className="vln vl-cursor" style={{ left: pc(xp(Math.min(sh, last))) }} />
      </div>
      <div className="lgut">
        {rows.map((x) => {
          const on = ['think', 'tool', 'wait'].includes(x.st);
          return (
            <div
              key={x.l.role}
              className={'lname ' + (on ? 'on' : '')}
              style={{ top: x.top }}
              title={x.l.full + ' · ' + LANE_WORD[x.st]}
            >
              <AGlyph role={x.l.role} cls="xs" />
              {x.l.name}
              <span className="sr"> · {LANE_WORD[x.st]}</span>
            </div>
          );
        })}
      </div>
    </div>
  );
}
