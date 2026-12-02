/**
 * The interactive equity chart (mock `plot()`, `eqPaint()`, `eqReadout()`), shared by the desk and the
 * performance screen. Hover, touch and the keyboard inspect a day; click, Enter or Space pins a comparison
 * point. Every figure comes from the server: values, per-day changes, and the deltas against the pinned point
 * (the `anchor` query of equity-history). Numbers appear only as pixel geometry.
 *
 * Interface (stable):
 *   <EquityChart range?={'1W'|'1M'|'3M'} onRangeChange?={(r) => void} />
 * With no props the chart follows the shared range of the Agent Room UI state (`useUi().range`), like the mock's
 * global `range`. The book is the current one (`useStore().accountId`).
 */
import { useStore } from '../../state/store';
import { Fragment, useRef, useState, type KeyboardEvent, type PointerEvent, type ReactNode } from 'react';
import type { EquityRange } from '../../api/client';
import { setUi, useUi } from '../../room/uiState';
import { moneyStr, smoney } from '../../ui/format';
import { Empty, Notice } from '../../ui/primitives';
import { dateLabel, equityAxis, isNeg, unsigned, useEquity } from './data';

export interface EquityChartProps {
  range?: EquityRange;
  onRangeChange?: (range: EquityRange) => void;
}

const RANGES: EquityRange[] = ['1W', '1M', '3M'];

/** Geometry of the mock's 630x190 viewBox. */
const eqX = (i: number, n: number) => 56 + (i * 560) / (n - 1);
const L = (x: number) => (x / 630) * 100 + '%';
const T = (y: number) => (y / 190) * 100 + '%';

function Inner({ range, onRangeChange }: { range: EquityRange; onRangeChange: (r: EquityRange) => void }) {
  const { mode: env } = useStore();
  const base = useEquity(range, 0);
  const data = base.data;
  const [sel, setSel] = useState<number | null>(null);
  const [anchor, setAnchor] = useState<number | null>(null);
  // the server measures every delta from the pinned point
  const pinned = useEquity(range, anchor && anchor > 0 ? anchor : null).data;
  const wrap = useRef<HTMLDivElement>(null);

  const head = (readout: ReactNode) => (
    <div className="cardhead">
      <div>
        <h2>Account equity</h2>
        <div id="eqRead" aria-live="off" style={{ marginTop: 4 }}>
          {readout}
        </div>
      </div>
      <div className="seg" role="group" aria-label="Time range">
        {RANGES.map((k) => (
          <button type="button" key={k} data-do="period" data-arg={k} aria-pressed={k === range} onClick={() => onRangeChange(k)}>
            {k}
          </button>
        ))}
      </div>
    </div>
  );

  if (!data || !Array.isArray(data.points) || data.points.length < 2) {
    return (
      <section className="card">
        {head(null)}
        <div className="pad">{base.error ? <Notice>{base.error}</Notice> : <Empty>Loading…</Empty>}</div>
      </section>
    );
  }

  const n = data.points.length;
  const vals = data.points.map(Number);
  // bounds and tick labels in integer cents (equityAxis); `vals`, `min`, `max` are pixel geometry only
  const axis = equityAxis(data.points);
  const { min, max } = axis;
  const X = (i: number) => eqX(i, n);
  const Y = (v: number) => 12 + ((max - v) / (max - min)) * 150;
  const line = vals.map((v, i) => (i ? 'L' : 'M') + X(i).toFixed(2) + ' ' + Y(v).toFixed(2)).join(' ');
  const i = sel ?? n - 1;
  const dates = Array.isArray(data.dates) ? data.dates : [];
  const label = (k: number) => (dates[k] ? dateLabel(dates[k]!) : '#' + (k + 1));

  /** Every comparison is the server's: `anchor.changes[k]` / `anchor.change_pcts[k]` (day k versus the anchor point). */
  const readout = (k: number) => {
    const from = anchor != null && anchor !== k ? anchor : 0;
    const src = from !== 0 && pinned?.anchor?.index === from ? pinned : data;
    const d = src.anchor?.changes?.[k] ?? '0';
    const pct = src.anchor?.change_pcts?.[k];
    const up = !isNeg(d);
    return (
      <>
        <b className="mono" style={{ fontSize: 22, fontWeight: 500, letterSpacing: '-.02em' }}>
          {moneyStr(data.points[k]!)}
        </b>{' '}
        <span className={'mono ' + (up ? 'pos' : 'neg')} style={{ fontSize: 12.5 }}>
          {(up ? '▲ ' : '▼ ') + smoney(d) + (pct == null ? '' : ' (' + (up ? '+' : '−') + unsigned(pct) + '%)')}
        </span>{' '}
        <small>{(k === n - 1 && sel == null ? 'now' : 'on ' + label(k)) + ' · since ' + label(src.anchor?.index ?? 0)}</small>
      </>
    );
  };

  const indexAt = (e: PointerEvent | { clientX: number }) => {
    const r = wrap.current!.getBoundingClientRect();
    const x = ((e.clientX - r.left) / r.width) * 630;
    return Math.max(0, Math.min(n - 1, Math.round(((x - 56) / 560) * (n - 1))));
  };
  const pin = (k: number) => {
    setAnchor(anchor === k ? null : k);
    setSel(k);
  };
  const onKey = (e: KeyboardEvent) => {
    const to = { ArrowLeft: i - 1, ArrowRight: i + 1, Home: 0, End: n - 1, PageDown: i - 5, PageUp: i + 5 }[e.key as string];
    if (to != null) {
      e.preventDefault();
      setSel(Math.max(0, Math.min(n - 1, to)));
    } else if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      pin(i);
    } else if (e.key === 'Escape') setSel(null);
  };

  const fx = X(i) / 630;
  const tip = sel != null && (
    <>
      <small>{label(i)}</small>
      <b>{moneyStr(data.points[i]!)}</b>
      <span className={isNeg((Array.isArray(data.changes) ? data.changes[i] : undefined) ?? '0') ? 'neg' : 'pos'}>{smoney((Array.isArray(data.changes) ? data.changes[i] : undefined) ?? '0') + ' on the day'}</span>
    </>
  );
  const tipStyle =
    sel != null
      ? {
          left: L(X(i)),
          top: T(Math.max(8, Y(vals[i]!) - 14)),
          transform: 'translate(' + (fx < 0.2 ? '0' : fx > 0.8 ? '-100%' : '-50%') + ',-100%)',
        }
      : undefined;
  const EC = env === 'live' ? 'Live' : 'Paper';

  return (
    <section className="card">
      {head(readout(i))}
      <div className="pad" style={{ paddingTop: 8 }}>
        <div
          className="eqwrap"
          id="eqwrap"
          ref={wrap}
          tabIndex={0}
          role="slider"
          aria-label={EC + ' account equity by day. Use the arrow keys to inspect a day, Enter to pin a comparison point.'}
          aria-valuemin={0}
          aria-valuemax={n - 1}
          aria-valuenow={i}
          aria-valuetext={label(i) + ', ' + moneyStr(data.points[i]!)}
          onPointerMove={(e) => setSel(indexAt(e))}
          onPointerDown={(e) => e.pointerType === 'touch' && setSel(indexAt(e))}
          onPointerLeave={() => document.activeElement !== wrap.current && setSel(null)}
          onClick={(e) => pin(indexAt(e))}
          onKeyDown={onKey}
          // focus moving to the card's own controls (range, "Clear comparison point") keeps the inspected day until the
          // click lands: clearing it on mousedown re-flows the readout and moves the control from under the pointer
          onBlur={(e) => {
            const to = e.relatedTarget as Node | null;
            if (!to || !e.currentTarget.closest('section')?.contains(to)) setSel(null);
          }}
        >
          <svg className="eq" viewBox="0 0 630 190" preserveAspectRatio="none" aria-hidden="true">
            <defs>
              <linearGradient id="eqa" x1="0" y1="0" x2="0" y2="1">
                <stop offset="0%" stopColor="#9B87F5" stopOpacity=".38" />
                <stop offset="100%" stopColor="#9B87F5" stopOpacity="0" />
              </linearGradient>
              <linearGradient id="eql" x1="0" y1="0" x2="1" y2="0">
                <stop offset="0%" stopColor="#5B8DEF" />
                <stop offset="100%" stopColor="#7C66F0" />
              </linearGradient>
            </defs>
            {[0, 1, 2, 3].map((k) => {
              const v = axis.tickValues[k]!;
              return (
                <Fragment key={k}>
                  <path d={'M56 ' + Y(v) + 'H616'} style={{ stroke: 'var(--line)' }} strokeDasharray="2 5" />
                  <text x="0" y={Y(v) + 4} style={{ fill: 'var(--dim)' }} fontSize="11">
                    {axis.labels[k]}
                  </text>
                </Fragment>
              );
            })}
            <path d={line + ' L616 162H56Z'} fill="url(#eqa)" />
            <path d={line} stroke="url(#eql)" fill="none" strokeWidth="2.4" vectorEffect="non-scaling-stroke" />
            {[0, Math.floor((n - 1) / 2), n - 1].map((k, j) => (
              <text key={j} x={X(k)} y="184" textAnchor={(['start', 'middle', 'end'] as const)[j]} fontSize="11" style={{ fill: 'var(--dim)' }}>
                {label(k)}
              </text>
            ))}
          </svg>
          <i className="eqline" id="eqLine" hidden={sel == null} style={{ left: L(X(i)) }} />
          <i
            className="eqanchor"
            id="eqAnchor"
            hidden={anchor == null}
            style={anchor != null ? { left: L(X(anchor)), top: T(Y(vals[anchor]!)) } : undefined}
          />
          <i className="eqdot" id="eqDot" style={{ left: L(X(i)), top: T(Y(vals[i]!)) }} />
          <div className="eqtip" id="eqTip" hidden={sel == null} style={tipStyle}>
            {tip}
          </div>
        </div>
        <div className="legend" style={{ justifyContent: 'space-between' }}>
          <span>
            <i className="sw" style={{ background: 'linear-gradient(90deg,#5B8DEF,#7C66F0)', height: 3 }} />
            {EC + ' account equity' + (data.illustrative ? ' · illustrative history' : '')}
          </span>
          <span id="eqHint">
            {anchor != null ? (
              <button type="button" className="btn sm ghost" data-do="eqClear" onClick={() => setAnchor(null)}>
                Clear comparison point
              </button>
            ) : (
              'Hover or use ← → to inspect a day. Click to pin a comparison point.'
            )}
          </span>
        </div>
      </div>
    </section>
  );
}

export function EquityChart({ range, onRangeChange }: EquityChartProps = {}) {
  const ui = useUi();
  const current = range ?? ui.range;
  const change = onRangeChange ?? ((r: EquityRange) => setUi({ range: r }));
  // a new range starts clean, like the mock's `plot()`
  return <Inner key={current} range={current} onRangeChange={change} />;
}
