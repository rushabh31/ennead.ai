/**
 * Agent Room · Evidence view (reference `evidenceMarkup`): every card the server recorded so far, by section. The
 * header counts the cards only (deviation `room-evidence-total`: no " of M").
 */
import { Empty, Notice } from '../../ui/primitives';
import type { RoomData } from '../data';
import { EvCard } from './EvCard';
import { evidenceSections, useRunEvidence } from './viewData';

export interface EvidenceViewProps {
  d: RoomData;
  /** the run clock (d.rank); the server answers for the visible bar */
  known: number;
  /** setRoomView('live'), show the bar on the chart, focusChart() */
  onJump: (bar: number) => void;
}

export function EvidenceView({ d, onJump }: EvidenceViewProps) {
  const seq = d.snap.last_seq ?? null;
  const { cards, runSource, loading, error } = useRunEvidence(d.runId, undefined, { seq, environment: d.live ? 'live' : 'paper' });
  if (loading && !cards.length) return null;
  const secs = evidenceSections(cards, d.symbol);
  const shown = secs.filter((s) => s.items.length);
  const pending = secs.filter((s) => !s.items.length).map((s) => s.title);
  return (
    <>
      <section className="card pad" style={{ marginBottom: '16px' }}>
        <div className="actions" style={{ justifyContent: 'space-between' }}>
          <div>
            <h2 style={{ margin: 0, fontSize: '18px', fontWeight: 600, letterSpacing: '-.01em' }}>Everything this decision rests on</h2>
            <p className="muted" style={{ margin: '4px 0 0', fontSize: '13.5px', maxWidth: '78ch' }}>
              Each headline, quote, calculation and rule the crew used, in the order it was found, with its source and the time it was
              seen. Nothing here was written after the fact.
            </p>
          </div>
          <div className="stat">
            <span className="eyebrow">Recorded so far</span>
            <b>{String(cards.length)}</b>
          </div>
        </div>
        {pending.length && !d.ended ? (
          <p className="dim" style={{ fontSize: '12.5px', margin: '12px 0 0' }}>
            {'Still to come as the run continues: ' + pending.join(' · ') + '.'}
          </p>
        ) : null}
      </section>
      {error ? <Notice cls="warn">The evidence could not be loaded. It will load again with the next update.</Notice> : null}
      {shown.length ? (
        shown.map((s) => (
          <section className="evsec" key={s.key}>
            <div className="evhead">
              <div>
                <h2>{s.title}</h2>
                <p>{s.sub}</p>
              </div>
              <span className="pill">{s.items.length + ' item' + (s.items.length > 1 ? 's' : '')}</span>
            </div>
            <div className="evgrid">
              {s.items.map((x) => (
                <EvCard key={x.ref + '|' + x.number} d={d} x={x} jump={onJump} runSource={runSource} />
              ))}
            </div>
          </section>
        ))
      ) : (
        <Empty>No evidence recorded yet.</Empty>
      )}
    </>
  );
}
