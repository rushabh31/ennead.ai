/** The right column (mock `sideCards`, `ladderMarkup`): your call, the crew's thinking, trade plan, strategy duel, Challenger's dissent. */
import type { ReactNode } from 'react';
import { smoney } from '../ui/format';
import { AGlyph, Card, Icon, Pill } from '../ui/primitives';
import {
  negate,
  planAt,
  strategyLabel,
  tradeAt,
  type DissentData,
  type Level,
  type RoomData,
  type Trade,
} from './data';
import { pc } from './geometry';
import { CallCard, type CallCardProps } from './CallCard';
import { levelsAt, type Negotiation } from './negotiation';
import { setRoomView } from './uiState';
import { views } from './viewSlots';

export { CallCard, DeskCallCard, useCallCard, type CallCardProps, type Working } from './CallCard';

const ThinkCard = views.ThinkCard;

const hd = (role: number, text: string) => (
  <span style={{ display: 'inline-flex', alignItems: 'center', gap: 9 }}>
    <AGlyph role={role} cls="xs" />
    {text}
  </span>
);

/** Ladder scale: the mock's 49.35 to 51.25, widened when a rung would leave it. */
function ladderScale(prices: number[]) {
  let max = 51.25;
  let min = 49.35;
  const hi = Math.max(...prices);
  const lo = Math.min(...prices);
  if (hi > max - 0.05) max = hi + 0.15;
  if (lo < min + 0.05) min = lo - 0.15;
  return (p: number) => pc(Math.max(0, Math.min(100, ((max - p) / (max - min)) * 100)));
}

function Ladder({ d, sh, t, levels }: { d: RoomData; sh: number; t: Trade; levels: Level[] }) {
  const lvl = (k: string) => levels.find((l) => l.kind === k);
  const t2 = lvl('target2');
  const t1 = lvl('target1');
  const raised = t.v2Bar !== null ? lvl('stop_raised') : undefined;
  const base = lvl('stop') ?? lvl('old_stop');
  const quantity = d.proposal?.quantity;
  const entry = t.full
    ? (lvl('entry')?.price ?? d.proposal?.limit_price)
    : (d.proposal?.limit_price ?? lvl('entry')?.price);
  const stop = raised ?? base;
  const last = d.bars[Math.max(0, Math.min(sh, d.bars.length - 1))]?.close;
  if (last === undefined) return null;
  if (!entry || !stop) return null;
  const ly = ladderScale([...levels.map((l) => Number(l.price)), Number(entry), Number(last)]);
  const rung = (price: string, label: string, right: string, color: string, cls = '') => (
    <div key={label} className={'rung ' + cls} style={{ top: ly(Number(price)) }}>
      <i className="knob" style={{ background: color }} />
      <div>
        <span>{label}</span>
        <b style={{ color: cls ? 'inherit' : color }}>{right}</b>
      </div>
    </div>
  );
  const top = t2 ?? t1;
  return (
    <div
      className="ladder"
      role="img"
      aria-label={`Price ladder: ${t2 ? `target 2 at ${t2.price}, ` : ''}${t1 ? `target 1 at ${t1.price}, ` : ''}entry near ${entry}, stop at ${stop.price}, last price ${last}`}
    >
      {top ? (
        <i
          className="spine"
          style={{
            top: ly(Number(top.price)),
            bottom: `calc(100% - ${ly(Number(entry))})`,
            background: 'var(--green)',
          }}
        />
      ) : null}
      {Number(stop.price) < Number(entry) ? (
        <i
          className="spine"
          style={{
            top: ly(Number(entry)),
            bottom: `calc(100% - ${ly(Number(stop.price))})`,
            background: 'var(--red)',
          }}
        />
      ) : null}
      {t2
        ? rung(
            t2.price,
            `Target 2 · sell ${t2.qty ?? ''}${t.t2 ? ' ✓' : ''}`,
            `${t2.price}${t2.pnl ? ' · ' + smoney(t2.pnl) : ''}`,
            'var(--green-t)',
          )
        : null}
      {t1
        ? rung(
            t1.price,
            `Target 1 · sell ${t1.qty ?? ''}${t.t1 ? ' ✓' : ''}`,
            `${t1.price}${t1.pnl ? ' · ' + smoney(t1.pnl) : ''}`,
            'var(--green-t)',
          )
        : null}
      {raised
        ? rung(
            raised.price,
            'Stop · raised',
            `${raised.price}${raised.pnl ? ' · ' + smoney(raised.pnl) : ''}`,
            'var(--red)',
          )
        : null}
      {rung(
        entry,
        t.full ? `Entry · ${quantity} filled` : `Entry · up to ${quantity}`,
        (t.full ? 'avg ' : '≤ ') + entry,
        'var(--blue)',
      )}
      {base
        ? raised
          ? rung(base.price, 'Old stop', base.price, 'var(--red-t)', 'ghost')
          : rung(
              base.price,
              'Stop · sell all',
              `${base.price} · ${smoney(base.pnl ?? negate(d.proposal?.planned_loss ?? '0'))}`,
              'var(--red-t)',
            )
        : null}
      <i className="nowp" style={{ top: ly(Number(last)) }} title={'Last price ' + last} />
    </div>
  );
}

export function PlanCard({ d, sh, t, neg }: { d: RoomData; sh: number; t: Trade; neg?: Negotiation | null }) {
  const plan = planAt(d, sh);
  const base = (plan?.levels ?? []).filter((l) => l.from <= sh);
  // while the decision waits, the ladder shows the selected point (a draft or the crew's)
  const levels = d.pending ? levelsAt(base, neg?.point) : base;
  const revision = plan?.revisions.filter((r) => r.version > 1 && r.bar <= sh).at(-1);
  let body: ReactNode;
  if (!t.planned || t.gate)
    body = (
      <p className="muted" style={{ fontSize: '13px', margin: 0 }}>
        The Portfolio planner writes the plan once a strategy is chosen.
      </p>
    );
  else if (t.declined)
    body = (
      <p className="muted" style={{ fontSize: '13px', margin: 0 }}>
        Plan v1 was not used. You declined the proposal.
      </p>
    );
  else
    body = (
      <>
        {revision ? (
          <div
            style={{
              fontSize: '12.5px',
              color: 'var(--blue-t)',
              background: 'var(--blue-bg)',
              borderRadius: 10,
              padding: '8px 11px',
              marginBottom: 6,
            }}
          >
            {`Revised ${d.label(revision.bar)} · ${revision.text}`}
          </div>
        ) : null}
        <Ladder d={d} sh={sh} t={t} levels={levels} />
        <div className="eyebrow" style={{ margin: '12px 0 4px' }}>
          The thesis ends if
        </div>
        <ul className="plist">
          {(plan?.invalidations ?? []).map((x) => (
            <li key={x}>{x}</li>
          ))}
        </ul>
        {t.exit ? (
          <div className="pill mint" style={{ marginTop: 10 }}>
            <Icon k="check" />
            Plan complete
          </div>
        ) : null}
      </>
    );
  return (
    <Card
      title={hd(6, 'Trade plan')}
      action={t.planned && !t.gate && !t.declined ? <Pill cl="info">{'v' + (t.v2Bar !== null ? 2 : 1)}</Pill> : ''}
    >
      <div className="pad">{body}</div>
    </Card>
  );
}

export function StrategyCard({ d, t }: { d: RoomData; t: Trade }) {
  const chosen = t.vis.find((e) => e.role === 4 && e.kind === 'Decision');
  const p = d.proposal;
  let body: ReactNode;
  if (t.gate)
    body = (
      <p className="muted" style={{ fontSize: '13px', margin: 0 }}>
        No strategy chosen. Entry was blocked at {d.label(t.gate.bar)}:{' '}
        {d.snap.run.reason || 'eligibility check failed'}
      </p>
    );
  else if (chosen)
    body = (
      <>
        <p
          style={{
            margin: '0 0 12px',
            fontSize: '13px',
            lineHeight: 1.55,
            color: 'var(--text2)',
          }}
        >
          {p?.rationale ?? chosen.detail}
        </p>
        {p ? (
          <div className="duel">
            <div>
              <b>{strategyLabel(p.strategy_version)}</b>
              <b className="mono pos">{Number(p.score_bp)} bp</b>
              <span className="bar">
                <i
                  style={{
                    width: Math.min(100, Math.max(0, (Number(p.score_bp) / 20) * 100)) + '%',
                    background: 'var(--green)',
                  }}
                />
              </span>
            </div>
            {p.runner_up ? (
              <div>
                <span className="muted">Runner-up · {strategyLabel(p.runner_up.strategy_version)}</span>
                <span className="mono muted">{Number(p.runner_up.score_bp)} bp</span>
                <span className="bar">
                  <i
                    style={{
                      width: Math.min(100, Math.max(0, (Number(p.runner_up.score_bp) / 20) * 100)) + '%',
                      background: 'rgba(var(--ink),.3)',
                    }}
                  />
                </span>
              </div>
            ) : null}
          </div>
        ) : null}
        {p?.runner_up?.note ? (
          <p className="dim" style={{ fontSize: '12px', margin: '8px 0 0' }}>
            {p.runner_up.note}
          </p>
        ) : null}
      </>
    );
  else
    body = (
      <p className="muted" style={{ fontSize: '13px', margin: 0 }}>
        The Strategy selector is still reading the evidence.
      </p>
    );
  return (
    <Card title={hd(4, 'Why this strategy')} sub={chosen && !t.gate ? `Chosen ${d.label(chosen.bar)} ET` : ''}>
      <div className="pad">{body}</div>
    </Card>
  );
}

const SEV: Record<DissentData['severity'], readonly [string, string]> = {
  Low: ['rgba(var(--ink),.08)', 'var(--sub)'],
  Medium: ['var(--amber-bg)', 'var(--amber-t)'],
  High: ['var(--red-bg)', 'var(--red-t)'],
};

export function DissentCard({ d, sh }: { d: RoomData; sh: number }) {
  const list = d.dissents.filter((x) => x.bar <= sh).sort((a, b) => b.bar - a.bar);
  const plan = (x: string | null) => (x ? (/^v\d/.test(x) ? 'Plan ' + x : x) : '');
  return (
    <Card title={hd(5, 'Challenger’s dissent')}>
      <div className="pad">
        {list.length ? (
          list.map((x, i) => (
            <div
              key={x.bar + x.claim}
              style={
                i < list.length - 1
                  ? {
                      paddingBottom: 12,
                      marginBottom: 12,
                      borderBottom: '1px solid var(--line)',
                    }
                  : undefined
              }
            >
              <div className="actions">
                <span
                  className="sev"
                  style={{
                    background: SEV[x.severity][0],
                    color: SEV[x.severity][1],
                  }}
                >
                  {x.severity}
                </span>
                <span className="mono dim" style={{ fontSize: '11px' }}>
                  {d.label(x.bar)}
                  {x.onPlan ? ' · on ' + plan(x.onPlan) : ''}
                </span>
              </div>
              <p
                style={{
                  margin: '6px 0 4px',
                  fontSize: '13px',
                  lineHeight: 1.5,
                }}
              >
                {x.claim}
              </p>
              {x.answer ? (
                <p className="muted" style={{ margin: 0, fontSize: '12px' }}>
                  Answer: {x.answer}
                </p>
              ) : null}
            </div>
          ))
        ) : (
          <p className="muted" style={{ fontSize: '13px', margin: 0 }}>
            No objections yet.
          </p>
        )}
      </div>
    </Card>
  );
}

/** The right column: your call, then D's ThinkCard, the trade plan, the strategy duel and the Challenger's dissent. */
export function Side(props: Omit<CallCardProps, 't'> & { t?: Trade }) {
  const { d, sh } = props;
  const t = props.t ?? tradeAt(d, sh);
  return (
    <>
      <CallCard {...props} t={t} context="room" />
      <ThinkCard d={d} sh={sh} onAllAgents={() => setRoomView('team')} />
      <PlanCard d={d} sh={sh} t={t} neg={props.neg} />
      <StrategyCard d={d} t={t} />
      <DissentCard d={d} sh={sh} />
    </>
  );
}


