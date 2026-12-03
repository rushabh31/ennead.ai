/** Mock `desk()` watch card: "What the crew is watching", the nine roles and the next triggers. */
import type { CrewState } from '../../api/types';
import { copy } from '../../copy';
import { selectRunId, useUi } from '../../room/uiState';
import { useRun } from '../../room/useRun';
import { useStore } from '../../state/store';
import { useTheme } from '../../theme/theme';
import { AGlyph, Empty, LinkTo, Notice, Row, agentColor } from '../../ui/primitives';
import { knownEvents, SHORT_ROLE, STATE_WORD } from './data';

export function Watch() {
  const { runs, candidates, errors, summary } = useStore();
  const ui = useUi();
  const { theme } = useTheme();
  const runId = selectRunId(runs, ui);
  const run = runs?.find((r) => r.run_id === runId);
  const { room } = useRun(runId, !!runId, 0);
  const evs = knownEvents(room);
  // A real desk lists only the candidates the crew watches; skipped ones are explained on
  // Opportunities (deviation watch-eligible-only). The demo keeps the reference's full list.
  const real = summary?.workspace_kind === 'real';
  const watched = candidates?.items.filter((c) => !real || c.state === 'Eligible') ?? [];
  const states: CrewState[] = Array.from({ length: 9 }, (_, i) => room?.crew?.find((c) => c.role === i)?.state ?? 'idle');
  return (
    <section className="card">
      <div className="cardhead">
        <div>
          <h2>What the crew is watching</h2>
          <small>{run ? run.display_id + ' · ' + run.status : ''}</small>
        </div>
        <LinkTo label="Agent Room" route="room" style_="ghost" />
      </div>
      <div className="pad">
        <div className="crewgrid" style={{ gridTemplateColumns: 'repeat(auto-fill,minmax(150px,1fr))' }}>
          {SHORT_ROLE.map((name, i) => {
            const last = evs.filter((x) => x.role === i).at(-1);
            const on = states[i] === 'think' || states[i] === 'tool';
            return (
              <div className={'crewcell ' + (on ? 'act' : '')} style={{ '--c': agentColor(i, theme) } as React.CSSProperties} key={i}>
                <AGlyph role={i} cls={on ? 'act' : ''} />
                <div style={{ minWidth: 0 }}>
                  <b>{name}</b>
                  <small>{on || !last ? STATE_WORD[states[i]!] : last.title}</small>
                </div>
              </div>
            );
          })}
        </div>
        <div className="eyebrow" style={{ margin: '16px 0 4px' }}>
          Next triggers
        </div>
        {candidates && !candidates.items.length ? (
          <Empty>{copy.deskStatus.oppsEmpty}</Empty>
        ) : candidates && !watched.length ? (
          <Empty>{copy.deskStatus.watchNone}</Empty>
        ) : candidates ? (
          watched.map((c) => (
            <Row
              key={c.sym}
              l={
                <span style={{ fontSize: 13.5 }}>
                  <b>{c.sym}</b> <span className="muted">{'· ' + c.strategy}</span>
                </span>
              }
              r={
                <span className="dim" style={{ fontSize: 12.5 }}>
                  {c.valid_until ?? '—'}
                </span>
              }
            />
          ))
        ) : errors.candidates ? (
          <Notice>{errors.candidates}</Notice>
        ) : (
          <Empty>Loading…</Empty>
        )}
      </div>
    </section>
  );
}
