/**
 * The decision item of the queue (mock `deskQueue()` pending branch): "Why the crew wants this trade" and the
 * call card. The reasons come only from `RunSnapshot.rationale_seqs` (rulings §3): no title matching.
 */
import { DeskCallCard } from '../../room/CallCard';
import { minuteLabel, strategyLabel } from '../../room/data';
import { tapeRows } from '../../room/model';
import { useRun } from '../../room/useRun';
import { useStore } from '../../state/store';
import { useTheme } from '../../theme/theme';
import { AGlyph, Btn, Empty, Notice, agentColor } from '../../ui/primitives';
import { actorName, openRun } from './data';

export function ApprovalItem({ runId, displayId, symbol }: { runId: string; displayId: string; symbol: string }) {
  const { mode: env } = useStore();
  const { theme } = useTheme();
  const { room, error } = useRun(runId, true, 0);
  const rows = room ? tapeRows(room) : [];
  const why = (room?.rationale_seqs ?? []).flatMap((seq) => rows.find((r) => r.seq === seq) ?? []);
  const strategy = strategyLabel(room?.decision?.proposal?.strategy_version);
  return (
    <div className="qitem">
      <section className="card">
        <div className="cardhead">
          <div>
            <h2>Why the crew wants this trade</h2>
            <small>{displayId + ' · ' + symbol + (strategy ? ' · ' + strategy : '')}</small>
          </div>
          <Btn label="See it on the chart" action="openRun" style_="sm" arg={displayId} onClick={() => openRun(runId)} />
        </div>
        <div className="pad" style={{ paddingTop: 4, paddingBottom: 4 }}>
          {!room ? (
            error ? <Notice>{error}</Notice> : <Empty>Loading…</Empty>
          ) : why.length ? (
            why.map((x) => (
              <div className="feedmini" key={x.seq + '|' + x.title}>
                <AGlyph role={x.role} />
                <div>
                  <b style={{ color: agentColor(x.role, theme) }}>{actorName(x.role, env)}</b>{' '}
                  <span className="dim" style={{ fontSize: 11.5 }}>
                    {minuteLabel(room.clock.session_start, x.bar)}
                  </span>
                  <p>
                    <b style={{ color: 'var(--text)' }}>{x.title + '.'}</b>
                    {' ' + (x.detail ?? '')}
                  </p>
                </div>
              </div>
            ))
          ) : (
            <Empty>The crew's reasons are not in the record yet.</Empty>
          )}
        </div>
      </section>
      <DeskCallCard runId={runId} />
    </div>
  );
}
