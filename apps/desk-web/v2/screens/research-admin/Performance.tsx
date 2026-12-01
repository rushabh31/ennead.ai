/** Performance: attributed economics and the account equity chart. */
import { useLayoutEffect, useRef, useState } from 'react';
import { api, type Schemas } from '../../../src/api/client';
import { useUi, setUi, type Range } from '../../../src/room/uiState';
import { useStore } from '../../../src/state/store';
import { Empty, Money, Notice, PageHead, Panel, Row, Skeleton, Stat, Table, Tabs, formatUsd } from '../../design/primitives';
import { useAccountIdLocal } from './account';
import { useLoad } from './shared';

const RANGES: { key: Range; label: string }[] = [
  { key: '1W', label: '1W' },
  { key: '1M', label: '1M' },
  { key: '3M', label: '3M' },
];

function useWidth() {
  const ref = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(640);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    setWidth(Math.max(260, Math.round(el.getBoundingClientRect().width)));
    const ro = new ResizeObserver(([e]) => setWidth(Math.max(260, Math.round(e!.contentRect.width))));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return [ref, width] as const;
}

/** Equity line drawn at its real pixel width so labels never stretch. Geometry only; money text is the server's. */
function Plot({ history, width }: { history: Schemas['EquityHistory']; width: number }) {
  const H = 240;
  const L = 52,
    R = 14,
    T = 14,
    B = 30;
  const values = history.points.map(Number);
  const n = values.length;
  const min = Math.floor(Math.min(...values) / 250) * 250;
  const top = Math.ceil(Math.max(...values) / 250) * 250;
  // a flat series on a grid line still needs a vertical span
  const max = top > min ? top : min + 250;
  const x = (i: number) => (n > 1 ? L + (i * (width - L - R)) / (n - 1) : width - R);
  const y = (v: number) => T + ((max - v) / (max - min)) * (H - T - B);
  const line = values.map((v, i) => (i ? 'L' : 'M') + x(i).toFixed(1) + ' ' + y(v).toFixed(1)).join(' ');
  const last = values[n - 1]!;
  const anchors = ['start', 'middle', 'end'] as const;
  return (
    <svg className="ra-chart" role="img" viewBox={`0 0 ${width} ${H}`} aria-label={'Illustrative equity over ' + history.range + ', ending at ' + formatUsd(history.end)}>
      {[0, 1, 2, 3].map((i) => {
        const v = min + ((max - min) * i) / 3;
        return (
          <g key={i}>
            <line x1={L} x2={width - R} y1={y(v)} y2={y(v)} stroke="var(--hairline)" strokeWidth="1" strokeDasharray="3 4" />
            <text x={L - 8} y={y(v) + 4} textAnchor="end" fontSize="12" fill="var(--ink-2)">
              {'$' + (v / 1000).toFixed(2) + 'k'}
            </text>
          </g>
        );
      })}
      {n ? (
        <>
          <path d={line + ` L${x(n - 1).toFixed(1)} ${H - B} L${x(0).toFixed(1)} ${H - B}Z`} fill="var(--live-soft)" />
          <path d={line} stroke="var(--live)" fill="none" strokeWidth="2" strokeLinejoin="round" />
          <circle cx={x(n - 1)} cy={y(last)} r="5" fill="var(--live)" />
          <circle cx={x(n - 1)} cy={y(last)} r="10" fill="none" stroke="var(--live)" opacity=".4" />
        </>
      ) : null}
      {history.axis_labels.slice(0, 3).map((label, i) => (
        <text key={i} x={[L, (L + width - R) / 2, width - R][i]} y={H - 8} textAnchor={anchors[i]} fontSize="12" fill="var(--ink-2)">
          {label}
        </text>
      ))}
    </svg>
  );
}

function EquityChart() {
  const { range } = useUi();
  const { summary } = useStore();
  const accountId = useAccountIdLocal();
  const [box, width] = useWidth();
  const { data, error } = useLoad(() => api.getEquityHistory({ accountId: accountId!, range }), [accountId, range, summary?.watermark], !!accountId);
  return (
    <Panel title="Account equity" actions={<Tabs label="Equity range" tabs={RANGES} value={range} onChange={(k) => setUi({ range: k })} />}>
      <div className="ra-chart-head">
        <span style={{ color: 'var(--ink-2)', fontSize: 'var(--t-sm)' }}>Illustrative history · USD</span>
        {data ? <Stat label="Ending equity" value={formatUsd(data.end)} /> : null}
      </div>
      {error ? <Notice tone="loss">{error}</Notice> : null}
      <div ref={box}>
        {data ? data.points.length ? <Plot history={data} width={width} /> : <Empty>No equity history for this range yet. It builds as paper trades close.</Empty> : error ? null : <Skeleton lines={5} />}
      </div>
      <div className="ra-legend">
        <i /> Paper account equity
      </div>
    </Panel>
  );
}

export default function PerformanceScreen() {
  const { summary } = useStore();
  const accountId = useAccountIdLocal();
  const { data, error } = useLoad(() => api.getPerformance({ accountId: accountId! }), [accountId, summary?.watermark], !!accountId);
  return (
    <div className="ra-page">
      <PageHead title="Performance" lede="Closed fixture trades · Attributed economics in USD" />
      {error ? <Notice tone="loss">{error}</Notice> : null}
      {data ? (
        <div className="ra-kpis">
          <div className="ra-kpi">
            <Stat label="Gross realized" value={<Money value={data.gross_realized} signed />} note="Before fees" />
          </div>
          <div className="ra-kpi">
            <Stat label="Broker fees" value={<Money value={data.broker_fees} signed />} note="Entry and exit" />
          </div>
          <div className="ra-kpi">
            <Stat label="Model charges" value={<Money value={data.model_charges} signed />} note="Closed trades only" />
          </div>
          <div className="ra-kpi">
            <Stat label="Net contribution" value={<Money value={data.net_contribution} signed />} note="After all allocated costs" />
          </div>
        </div>
      ) : error ? null : (
        <Skeleton lines={2} />
      )}
      <EquityChart />
      <Panel title="Contribution by strategy" flush>
        {data ? (
          <Table
            label="Contribution by strategy"
            rows={data.by_strategy}
            rowKey={(s) => s.strategy_label}
            empty="No closed trades yet. Contribution by strategy appears after the first paper trade closes."
            columns={[
              { key: 's', header: 'Strategy', cell: (s) => s.strategy_label },
              { key: 'c', header: 'Closed trades', numeric: true, cell: (s) => s.closed_trades },
              { key: 'g', header: 'Gross', numeric: true, cell: (s) => <Money value={s.gross} signed /> },
              { key: 'o', header: 'Other costs', numeric: true, cell: (s) => <Money value={s.other_costs} signed /> },
              { key: 'n', header: 'Net', numeric: true, cell: (s) => <Money value={s.net} signed /> },
            ]}
          />
        ) : error ? null : (
          <div style={{ padding: 'var(--s-4)' }}>
            <Skeleton lines={3} />
          </div>
        )}
      </Panel>
      {data && (Number(data.unallocated_research) !== 0 || data.pending_cost_attempts > 0) ? (
        <Panel title="Not yet allocated to a trade">
          <Row l="Research spend with no trade" r={<Money value={data.unallocated_research} signed />} />
          <Row l="Cost attempts pending" r={data.pending_cost_attempts} />
        </Panel>
      ) : null}
    </div>
  );
}
