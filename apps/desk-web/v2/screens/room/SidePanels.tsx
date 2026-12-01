/** The right column: agent board, plan card, strategy and challenger, and the questions preview. */
import type { Snapshot, TapeEvent } from '../../../src/room/model';
import { setUi } from '../../../src/room/uiState';
import { moneyStr } from '../../../src/ui/format';
import { Button, Empty, Label, Money, Notice, Panel, Pill, Row } from '../../design/primitives';
import { usd, type Levels, type Terms } from './plan';
import { WORD, type BoardStatus, type RoleView } from './roles';

const TONE: Record<BoardStatus, string> = {
  scheduled: 'var(--plan)',
  boarding: 'var(--plan)',
  'in-flight': 'var(--live)',
  departed: 'var(--ink-2)',
  delayed: 'var(--plan)',
  diverted: 'var(--loss)',
  cancelled: 'var(--ink-3)',
};

export function AgentBoard({ rows, picked, onPick }: { rows: RoleView[]; picked: number; onPick: (index: number) => void }) {
  return (
    <Panel label="Agent board" flush>
      <table className="d-board rm-board" aria-label="Agent board">
        <tbody>
          {rows.map((r) => (
            <tr key={r.index} data-picked={r.index === picked || undefined} title={r.detail}>
              <td>{r.time}</td>
              <td>
                {r.index >= 0 ? (
                  <button type="button" className="rm-link" onClick={() => onPick(r.index)} aria-label={`${r.name}: show profile and evidence`}>
                    {r.name}
                  </button>
                ) : (
                  <div>{r.name}</div>
                )}
                {r.status === 'in-flight' || r.status === 'boarding' ? <small>{r.detail}</small> : null}
              </td>
              <td className="d-board-status" style={{ color: TONE[r.status] }}>
                {r.word ?? WORD[r.status]}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </Panel>
  );
}

interface PlanProps {
  snapshot: Snapshot;
  levels: Levels;
  terms: Terms;
  needsReview: boolean;
  onReview: () => void;
  terminal: boolean;
  onReceipt: () => void;
  answers: [string, string][];
}

export function PlanCard(p: PlanProps) {
  const { levels, terms } = p;
  const proposed = levels.form !== 'none';
  const waiting = !terms.schedule.length && !terms.stop;
  return (
    <Panel label="Plan" actions={proposed ? <Pill tone="plan">{p.snapshot.decision?.status.replace('_', ' ')}</Pill> : undefined}>
      {p.needsReview && p.snapshot.run.decision_id ? (
        <div className="rm-review-cta">
          <p>The entry is waiting for you. Nothing is sent to the paper venue until you approve.</p>
          <Button kind="primary" onClick={p.onReview}>
            Review entry
          </Button>
        </div>
      ) : null}
      {waiting ? (
        <Empty>{proposed ? 'The proposal did not publish its exit levels, so the route is not drawn.' : 'No plan has been filed yet. It appears once the team proposes an entry.'}</Empty>
      ) : (
        <>
          <Label as="h3">If on schedule</Label>
          {terms.schedule.length ? terms.schedule.map((t) => <p key={t} className="rm-term">{t}</p>) : <p className="rm-muted">The target is not published for this run.</p>}
          <Label as="h3">If diverted</Label>
          {terms.stop ? <p className="rm-term">{`Stop sells at ${terms.stop}`}</p> : <p className="rm-muted">No stop is in force.</p>}
          {terms.plannedLoss ? <Row l="Planned loss (server)" r={<Money value={'-' + terms.plannedLoss} signed />} /> : null}
          {terms.stress ? <Row l={`Stress exit ${usd(terms.stress.exit)}, est. loss`} r={<Money value={'-' + terms.stress.loss} signed />} /> : null}
          <p className="rm-muted">Figures are the server's proposal terms. Results appear on the receipt.</p>
        </>
      )}
      <div className="rm-facts">
        {p.answers.map(([l, r]) => (
          <Row key={l} l={l} r={r} />
        ))}
      </div>
      {p.terminal ? (
        <div className="rm-actions">
          <Button onClick={p.onReceipt}>Open receipt</Button>
        </div>
      ) : null}
    </Panel>
  );
}

export function StrategyPanel({ snapshot, levels, events }: { snapshot: Snapshot; levels: Levels; events: TapeEvent[] }) {
  const dissent = snapshot.events.some((e) => e.type === 'challenge.raised');
  const challenger = [...events].reverse().find((e) => e.role === 5);
  const decision = snapshot.decision;
  return (
    <Panel label="Strategy">
      {levels.strategy ? (
        <>
          <Row l="Selected" r={`${levels.strategy} · ${levels.scoreBp ?? '—'} bp`} />
          <Row l="Runner-up" r={levels.runnerUp ? `${levels.runnerUp.strategy} · ${levels.runnerUp.score} bp` : 'None eligible'} />
        </>
      ) : (
        <p className="rm-muted">The strategy is named when the planner files the proposal.</p>
      )}
      {decision ? <Row l="Cash reserved" r={moneyStr(decision.review.cash_reservation)} /> : null}
      <Label as="h3">{dissent ? 'Challenger dissent' : 'Challenger'}</Label>
      {challenger ? (
        <p className="rm-note-text">{challenger.detail}</p>
      ) : (
        <p className="rm-muted">The challenger has not reported yet.</p>
      )}
    </Panel>
  );
}

/** The backend for agent questions does not exist yet: nothing is shown but a labelled preview. */
export function QuestionsPreview() {
  return (
    <Panel label="Questions from the desk" actions={<Pill tone="plan">Preview</Pill>}>
      <Notice tone="plan">Agents cannot ask questions in this release. When they can, an open question will wait here with its answer choices, and the board will show the agent as waiting on you.</Notice>
    </Panel>
  );
}

