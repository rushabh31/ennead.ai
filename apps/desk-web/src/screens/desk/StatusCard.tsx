/**
 * Real desk 6.2 rows 1-6 and 17: the Desk's left card on a real workspace when nothing needs the person and no run is
 * in flight. Every sentence is `copy.deskStatus` fed with the server's codes and counts (`GET .../desk-status`); the
 * browser computes nothing. Reuses Ennead v10 elements only (`.card.clear`, `.actions`, `.pill`, `.asteps`, `.quad`).
 */
import { Fragment } from 'react';
import type { DeskStatus } from '../../api/types';
import { copy } from '../../copy';
import { useStore } from '../../state/store';
import { Icon, LinkTo, Notice } from '../../ui/primitives';
import { zoned } from './data';

const ds = copy.deskStatus;
const RUN_STAGES = ['RESEARCHING', 'PROPOSAL_READY', 'ORDER_SENT', 'IN_POSITION', 'CLOSED'];

/** The class of each of `copy.deskStatus.steps`: steps before the current one are done; a closed trade is all done. */
export function stepClasses(s: Pick<DeskStatus, 'stage' | 'lifecycle'>): ('done' | 'cur' | '')[] {
  const run = s.lifecycle && RUN_STAGES.includes(s.stage);
  const at = run ? (ds.stepIndex[s.lifecycle!.step] ?? 0) : (ds.stageStep[s.stage] ?? 0);
  const fin = s.stage === 'CLOSED';
  return ds.steps.map((_, i) => (fin || i < at ? 'done' : i === at ? 'cur' : ''));
}

/** The `h2` sentence of the stage. MANUAL_START never says the crew waits for an entry it cannot take. */
export function headline(s: DeskStatus): string {
  const d = s.discovery;
  const sym = s.lifecycle?.symbol ?? '';
  switch (s.stage) {
    case 'SCANNING':
      return ds.stage.SCANNING(d.phase === 'sources' ? null : d.total);
    case 'CALIBRATING':
      return ds.stage.CALIBRATING(d.done, d.total);
    case 'NO_EDGE':
      return s.stage_reason === 'NO_FOLLOWING_MANDATE' && d.with_edge > 0
        ? ds.stage.NO_EDGE_UNFOLLOWED(d.with_edge)
        : ds.stage.NO_EDGE(d.calibrated);
    case 'WATCHING':
      if (s.stage_reason === 'MANUAL_START') return ds.scanned(d.considered, d.calibrated, d.with_edge);
      return s.watching.length ? ds.stage.WATCHING(s.watching.map((w) => w.symbol)) : ds.nothingWatched;
    case 'RESEARCHING':
    case 'PROPOSAL_READY':
    case 'ORDER_SENT':
    case 'IN_POSITION':
    case 'CLOSED':
      return ds.stage[s.stage](sym);
    default:
      return ds.stage[s.stage];
  }
}

/** The `p.muted` detail of the stage, then the reason code's sentence when there is one. */
export function detail(s: DeskStatus, time: (iso: string | null) => string | null): string {
  const manual = s.stage === 'WATCHING' && s.stage_reason === 'MANUAL_START';
  const what =
    s.stage === 'MARKET_CLOSED'
      ? ds.detail.MARKET_CLOSED(time(s.market.opens_at))
      : s.stage === 'SCAN_PENDING'
        ? ds.detail.SCAN_PENDING(time(s.discovery.next_scan_at))
        : manual
          ? ds.detail.MANUAL_START
          : ds.detail[s.stage];
  const why = s.stage_reason && s.stage_reason !== 'MANUAL_START' ? ds.reason[s.stage_reason] : undefined;
  return why ? `${what} ${why}` : what;
}

export function StatusCard({ status: s }: { status: DeskStatus }) {
  const { mode } = useStore();
  // Market open/close and the pre-open scan run on the exchange clock, so always show New York time.
  const tz = 'America/New_York';
  const time = (iso: string | null) => {
    if (!iso) return null;
    const z = zoned(iso, tz);
    return `${z.time} ${z.zone}`;
  };
  const authority = s.autonomy.authority;
  const auto = authority === 'auto_paper';
  const steps = stepClasses(s);
  const a = s.autonomy;
  return (
    <section className="card clear">
      <div className="actions">
        {authority ? (
          <span className={'pill ' + (auto ? 'vio' : '')}>
            <Icon k={auto ? 'spark' : 'shield'} />
            {auto ? 'Autonomous · inside your limits' : authority === 'research_only' ? 'Research only · no orders are sent' : 'Review mode · asks before each order'}
          </span>
        ) : null}
        {s.market.session === 'open' ? (
          <span className="pill mint">
            <span className="dot live"></span>
            {ds.marketOpen}
          </span>
        ) : (
          <span className="pill">{ds.marketClosed(time(s.market.opens_at))}</span>
        )}
      </div>
      <h2>{headline(s)}</h2>
      <p className="muted" style={{ margin: '0 0 4px', maxWidth: '70ch' }}>
        {detail(s, time)}
      </p>
      <div className="asteps">
        {ds.steps.map((name, i) => (
          <Fragment key={name}>
            {i ? <i></i> : null}
            <span className={'astep ' + steps[i]}>{name}</span>
          </Fragment>
        ))}
      </div>
      {mode === 'live' && a.live_sessions_traded < a.live_sessions_recommended ? (
        <Notice>{ds.liveFirstUse(a.live_sessions_traded, a.live_sessions_recommended)}</Notice>
      ) : null}
      <div className="eyebrow">{ds.scanEyebrow}</div>
      <div className="quad quad4" style={{ margin: '8px 0 16px' }}>
        {(
          [
            [ds.quad.considered, s.discovery.considered],
            [ds.quad.passedFilter, s.discovery.passed_filter],
            [ds.quad.calibrated, s.discovery.calibrated],
            [ds.quad.withEdge, s.discovery.with_edge],
          ] as const
        ).map(([label, n]) => (
          <div key={label}>
            <small>{label}</small>
            <b>{n}</b>
          </div>
        ))}
      </div>
      <div className="actions">
        {s.stage === 'SETUP_NEEDED' ? (
          <LinkTo label={ds.openBrokers} route="brokers" style_="primary" />
        ) : (
          <LinkTo label={ds.seeCandidates} route="opportunities" style_="primary" />
        )}
        <LinkTo label={ds.editLimits} route="mandates" />
      </div>
    </section>
  );
}
