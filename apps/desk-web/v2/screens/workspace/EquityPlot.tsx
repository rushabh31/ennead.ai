/** Account equity history (port of src/screens/f1/EquityPlot.tsx), drawn from the server's points. */
import { api, type Schemas } from '../../../src/api/client';
import { copy } from '../../../src/copy';
import { setUi, useUi, type Range } from '../../../src/room/uiState';
import { useQuery } from '../../../src/screens/f1/shared';
import { useStore } from '../../../src/state/store';
import { formatUsd, Panel } from '../../design/primitives';
import { useWidth, Waiting } from './common';

const RANGES: Range[] = ['1W', '1M', '3M'];

/** Axis ticks are geometry only: "$2.05k". */
const tick = (v: number) => '$' + (v / 1000).toFixed(2) + 'k';

function Chart({ history }: { history: Schemas['EquityHistory'] }) {
  const [ref, width] = useWidth<HTMLDivElement>();
  const values = history.points.map(Number);
  const n = values.length;
  const h = width < 480 ? 180 : 220;
  const left = 52;
  const right = width - 12;
  const top = 12;
  const bottom = h - 26;
  const min = n ? Math.floor(Math.min(...values) / 250) * 250 : 0;
  const peak = n ? Math.ceil(Math.max(...values) / 250) * 250 : 250;
  // a flat series on a grid line still needs a vertical span
  const max = peak > min ? peak : min + 250;
  const x = (i: number) => (n > 1 ? left + (i * (right - left)) / (n - 1) : right);
  const y = (v: number) => top + ((max - v) / (max - min)) * (bottom - top);
  const line = values.map((v, i) => (i ? 'L' : 'M') + x(i).toFixed(1) + ' ' + y(v).toFixed(1)).join(' ');
  return (
    <div ref={ref}>
      <svg className="w-chart" width={width} height={h} viewBox={`0 0 ${width} ${h}`} role="img" aria-label={copy.chart.label(history.range, formatUsd(history.end), history.illustrative)}>
        {[0, 1, 2, 3].map((i) => {
          const v = min + ((max - min) * i) / 3;
          return (
            <g key={i}>
              <line className="w-grid-line" x1={left} x2={right} y1={y(v)} y2={y(v)} />
              <text x={left - 8} y={y(v) + 4} textAnchor="end">
                {tick(v)}
              </text>
            </g>
          );
        })}
        {n ? (
          <>
            <path className="w-area" d={line + ` L${x(n - 1)} ${bottom} L${x(0)} ${bottom}Z`} />
            <path className="w-series" d={line} />
            <circle cx={x(n - 1)} cy={y(values[n - 1]!)} r="4" fill="var(--ink)" />
          </>
        ) : null}
        {history.axis_labels.map((a, i, all) => (
          <text key={a + i} x={i === 0 ? left : i === all.length - 1 ? right : (left + right) / 2} y={h - 6} textAnchor={i === 0 ? 'start' : i === all.length - 1 ? 'end' : 'middle'}>
            {a}
          </text>
        ))}
      </svg>
    </div>
  );
}

export function EquityPlot() {
  const { accountId, summary } = useStore();
  const { range } = useUi(); // shared with Performance
  const history = useQuery(accountId && `${accountId}/${range}`, () => api.getEquityHistory({ accountId: accountId!, range }), summary?.equity);
  return (
    <Panel
      title={copy.chart.title}
      actions={
        <div className="w-seg" role="group" aria-label="Range">
          {RANGES.map((k) => (
            <button key={k} type="button" aria-pressed={k === range} onClick={() => setUi({ range: k })}>
              {k}
            </button>
          ))}
        </div>
      }
    >
      <p className="w-sub" style={{ marginBottom: 'var(--s-2)' }}>
        {copy.chart.sub(history.data?.illustrative ?? false)}
      </p>
      <Waiting data={history.data} error={history.error} lines={4}>
        {(hd) => <Chart history={hd} />}
      </Waiting>
      <div className="w-legend">
        <span>
          <i data-k="equity" />
          {copy.chart.legend.trim()}
        </span>
      </div>
    </Panel>
  );
}
