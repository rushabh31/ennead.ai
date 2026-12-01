/**
 * The selected agent's panel in the Crew view (reference `agentPanel`, selected branch only: the reference never shows
 * the unselected branch in Crew). Model, cost and duty come from the server's role states; thoughts and evidence
 * are server data.
 */
import { AGlyph, Btn } from '../../ui/primitives';
import { money } from '../../ui/format';
import type { RoomData } from '../data';
import { LANE_WORD } from '../Timeline';
import { EvCard } from './EvCard';
import { agentName, ThoughtRow } from './Thought';
import type { RunSource } from './copy';
import type { EvidenceCard } from './types';
import { crewStateAt, thoughtsAt } from './viewData';

export interface AgentPanelProps {
  d: RoomData;
  sh: number;
  role: number;
  /** the run's evidence cards at `sh`; undefined while they load */
  cards: readonly EvidenceCard[] | undefined;
  /** `RunEvidence.run_source` of those cards */
  runSource?: RunSource | null;
  onAllAgents: () => void;
}

export function AgentPanel({ d, sh, role: ro, cards, runSource, onAllAgents }: AgentPanelProps) {
  const name = agentName(d, ro);
  const mine = thoughtsAt(d, sh).filter((t) => t.role === ro);
  const ev = (cards ?? []).filter((x) => x.role === ro);
  const s = crewStateAt(d, ro, sh);
  const prof = ro >= 0 ? (d.roleStates.find((x) => x.index === ro) ?? d.roleStates[ro]) : undefined;
  const duty = ro >= 0 ? (prof?.duty ?? '') : ro === -1 ? 'Sends orders and reports acknowledgements and fills' : 'The final decision is always yours';
  const cost = prof?.cost ?? null;
  return (
    <section className="card" aria-label={name}>
      <div className="cardhead">
        <div className="listrow">
          <AGlyph role={ro} cls="lg" />
          <div>
            <h2 style={{ fontSize: '16px' }}>{name}</h2>
            <small>{duty}</small>
          </div>
        </div>
        <span className="actions">
          <span className={'pill ' + (s === 'think' || s === 'tool' ? 'info' : '')}>{LANE_WORD[s]}</span>
          <Btn label="All agents" action="teamNode" style_="sm" arg="" onClick={onAllAgents} />
        </span>
      </div>
      <div className="pad">
        {prof ? (
          <div className="quad" style={{ margin: '0 0 14px' }}>
            <div>
              <small>Model</small>
              <b style={{ fontSize: '12.5px' }}>{prof.model}</b>
            </div>
            <div>
              <small>Cost this run</small>
              <b>{mine.length && cost != null ? money(cost) : '—'}</b>
            </div>
          </div>
        ) : null}
        <div className="eyebrow">Reasoning, in its own words</div>
        {mine.length ? (
          mine
            .slice()
            .reverse()
            .map((t) => <ThoughtRow key={t.seq + '|' + t.bar} d={d} t={t} withWho={false} />)
        ) : (
          <p className="muted" style={{ fontSize: '13px' }}>
            {ro === -2
              ? 'Your answers appear in the commentary. Nothing is inferred about what you were thinking.'
              : 'Not involved yet at this point in the run.'}
          </p>
        )}
        {ev.length ? (
          <>
            <div className="eyebrow" style={{ margin: '16px 0 8px' }}>
              {'Evidence it produced · ' + ev.length}
            </div>
            <div style={{ display: 'grid', gap: '10px' }}>
              {ev.map((x) => (
                <EvCard key={x.ref + '|' + x.number} d={d} x={x} runSource={runSource} />
              ))}
            </div>
          </>
        ) : null}
      </div>
    </section>
  );
}
