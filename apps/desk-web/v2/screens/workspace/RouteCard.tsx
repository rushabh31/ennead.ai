/** The latest run as a route: the price track so far against the plan (target, entry, stop). */
import type { Schemas } from '../../../src/api/client';
import { copy } from '../../../src/copy';
import { rankOf, tapeEvents } from '../../../src/room/model';
import { clockAt } from '../../../src/ui/format';
import { Empty, formatUsd, Label, Notice, Panel, Pill, Skeleton } from '../../design/primitives';
import { RoomLink, RUN_BOARD, useWidth } from './common';

type Snapshot = Schemas['RunSnapshot'];

/** Pure drawing. Prices are positioned with numbers; every printed figure is the server's string. */
export function RouteChart({ snapshot }: { snapshot: Snapshot }) {
  const [ref, width] = useWidth<HTMLDivElement>();
  const rank = rankOf(snapshot, tapeEvents(snapshot.events));
  const known = snapshot.bars.slice(0, rank + 1);
  const decision = snapshot.decision;
  const proposal = typeof decision?.proposal === 'object' ? decision.proposal : undefined;
  const target = proposal?.exit_policy?.scale_out?.trigger_close_gte;
  const stop = proposal?.stop_trigger ?? decision?.review?.stop_trigger;
  const entry = proposal?.limit_price;
  const h = width < 480 ? 190 : 230;
  const left = 12;
  const right = width - 12;
  const top = 18;
  const bottom = h - 24;
  const prices = [...known.flatMap((b) => [Number(b.high), Number(b.low)]), ...[target, stop, entry].filter((v): v is string => !!v).map(Number)];
  const lo = prices.length ? Math.min(...prices) : 0;
  const hi = prices.length ? Math.max(...prices) : 1;
  const pad = (hi - lo || 1) * 0.08;
  const y = (v: number) => top + ((hi + pad - v) / (hi - lo + 2 * pad)) * (bottom - top);
  const slots = Math.max(snapshot.clock.last_bar, snapshot.bars.length - 1, 1);
  const x = (i: number) => left + (i * (right - left)) / slots;
  const track = known.map((b, i) => (i ? 'L' : 'M') + x(i).toFixed(1) + ' ' + y(Number(b.close)).toFixed(1)).join(' ');
  const last = known[known.length - 1];
  const sym = snapshot.instrument.symbol;
  return (
    <div ref={ref}>
      <svg
        className="w-chart"
        width={width}
        height={h}
        viewBox={`0 0 ${width} ${h}`}
        role="img"
        aria-label={`${sym} price track through ${clockAt(rank)} Eastern${last ? ', last close ' + formatUsd(last.close) : ''}${target ? ', target ' + formatUsd(target) : ''}${stop ? ', stop ' + formatUsd(stop) : ''}`}
      >
        {target ? (
          <g>
            <line className="w-target" x1={left} x2={right} y1={y(Number(target))} y2={y(Number(target))} />
            <text className="w-t-target" x={left + 2} y={y(Number(target)) - 5}>
              Target {formatUsd(target)}
            </text>
          </g>
        ) : null}
        {entry ? (
          <g>
            <line className="w-entry" x1={left} x2={right} y1={y(Number(entry))} y2={y(Number(entry))} strokeDasharray="1 3" />
            <text x={right - 2} y={y(Number(entry)) - 5} textAnchor="end">
              Entry limit {formatUsd(entry)}
            </text>
          </g>
        ) : null}
        {stop ? (
          <g>
            <line className="w-stop" x1={left} x2={right} y1={y(Number(stop))} y2={y(Number(stop))} />
            <text className="w-t-stop" x={left + 2} y={y(Number(stop)) - 5}>
              Stop {formatUsd(stop)}
            </text>
          </g>
        ) : null}
        {known.length ? <path className="w-track" d={track} /> : null}
        {last ? (
          <g>
            <circle className="w-halo" cx={x(known.length - 1)} cy={y(Number(last.close))} r="9" />
            <circle className="w-dot" cx={x(known.length - 1)} cy={y(Number(last.close))} r="4.5" />
          </g>
        ) : null}
        <text x={left} y={h - 6}>
          {clockAt(0)}
        </text>
        <text x={x(rank)} y={h - 6} textAnchor="middle" className="w-t-live">
          {clockAt(rank)}
        </text>
        <text x={right} y={h - 6} textAnchor="end">
          {clockAt(slots)}
        </text>
      </svg>
      <div className="w-legend">
        <span>
          <i /> Price track
        </span>
        {target ? (
          <span>
            <i data-k="plan" /> Planned target
          </span>
        ) : null}
        {stop ? (
          <span>
            <i data-k="stop" /> Stop (diversion)
          </span>
        ) : null}
      </div>
    </div>
  );
}

export function RouteCard({ run, snapshot, error, loading }: { run: Schemas['Run'] | undefined; snapshot: Snapshot | undefined; error?: string; loading: boolean }) {
  if (loading)
    return (
      <Panel label="Route">
        <Skeleton lines={5} />
      </Panel>
    );
  if (!run)
    return (
      <Panel label="Route">
        <Empty>No trade yet. Start a research run and the plan and price track appear here.</Empty>
      </Panel>
    );
  const board = RUN_BOARD[run.status];
  const decision = snapshot?.decision;
  const last = snapshot?.bars[Math.min(snapshot.clock.bar, snapshot.bars.length - 1)];
  return (
    <Panel label={`Route · ${run.display_id}`} actions={<RoomLink runId={run.run_id}>{copy.desk.candles}</RoomLink>}>
      <div className="w-route-head">
        <div>
          <div className="w-big">{snapshot ? `${snapshot.instrument.symbol} · ${snapshot.instrument.name}` : run.display_id}</div>
          <div className="w-inline" style={{ marginTop: 'var(--s-1)' }}>
            <Pill tone={board.status === 'in-flight' ? 'live' : board.status === 'delayed' || board.status === 'boarding' ? 'plan' : 'neutral'}>{run.status}</Pill>
            {run.mandate_name ? <span className="w-sub">{run.mandate_name}</span> : null}
          </div>
        </div>
        <div className="w-inline" style={{ gap: 'var(--s-6)' }}>
          {last ? (
            <div>
              <Label>Last close</Label>
              <div className="w-big">{formatUsd(last.close)}</div>
            </div>
          ) : null}
          {run.shares_held !== undefined ? (
            <div>
              <Label>Shares held</Label>
              <div className="w-big">{run.shares_held}</div>
            </div>
          ) : null}
          {snapshot?.waiting_for ? (
            <div>
              <Label>Waiting for</Label>
              <div className="w-big" style={{ color: 'var(--plan)' }}>
                {snapshot.waiting_for}
              </div>
            </div>
          ) : null}
        </div>
      </div>
      {decision?.review?.headline ? (
        <p style={{ marginBottom: 'var(--s-2)' }}>
          <span className="w-sub">Plan · </span>
          {decision.review.headline}
        </p>
      ) : null}
      {error && !snapshot ? <Notice tone="loss">{error}</Notice> : null}
      {!snapshot && !error ? <Skeleton lines={5} /> : null}
      {snapshot ? <RouteChart snapshot={snapshot} /> : null}
      {snapshot && !decision ? <p className="w-sub" style={{ marginTop: 'var(--s-2)' }}>No plan filed yet. The target and stop appear once the planner proposes an entry.</p> : null}
    </Panel>
  );
}
