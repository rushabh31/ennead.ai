/** Desk overview (port of src/screens/desk.tsx and its f1 parts), in the departures layout. */
import { useState } from 'react';
import { api, type Schemas } from '../../../src/api/client';
import { copy } from '../../../src/copy';
import { names } from '../../../src/routes';
import { useQuery } from '../../../src/screens/f1/shared';
import { useStore } from '../../../src/state/store';
import {
  Board,
  BoardRow,
  Button,
  Empty,
  formatUsd,
  LinkButton,
  Money,
  Notice,
  PageHead,
  Panel,
  Stat,
  StatusStrip,
} from '../../design/primitives';
import { CandidateDialog, score } from './CandidateDialog';
import { CandidatesTable } from './Opportunities';
import { dateTimeOf, EmptyNote, newestFirst, ROLE_PHASE, RUN_BOARD, timeOf, Waiting } from './common';
import { NewRunDialog } from './NewRunDialog';
import { RouteCard } from './RouteCard';
import { EquityPlot } from './EquityPlot';

type Candidate = Schemas['Candidate'];

function Featured({ onInspect }: { onInspect: (c: Candidate) => void }) {
  const { candidates, runs, errors } = useStore();
  const c = candidates?.items[0];
  const runId = candidates?.run_id ?? undefined;
  const run = useQuery(runId, () => api.getRun({ runId: runId! }), runs);
  const decisionId = run.data?.decision_id ?? undefined;
  const decision = useQuery(decisionId, () => api.getDecision({ decisionId: decisionId! }));
  const stress = decision.data?.review.modeled_gap_loss;
  return (
    <Panel label={copy.desk.featured}>
      <Waiting data={candidates} error={errors.candidates}>
        {() =>
          c ? (
            <>
              <div className="w-big">
                {c.sym} <span className="w-sub">{'· ' + c.name}</span>
              </div>
              <p className="w-sub">{copy.desk.version(c.strategy, c.v)}</p>
              <div className="w-inline" style={{ gap: 'var(--s-8)', margin: 'var(--s-3) 0 var(--s-4)' }}>
                <div>
                  <div className="w-sub">{copy.desk.score}</div>
                  <b className="w-big">{score(c.score) ?? copy.common.dash}</b>
                </div>
                <div>
                  <div className="w-sub">{copy.desk.stress}</div>
                  <b className="w-big">{stress === undefined ? copy.common.dash : formatUsd(stress)}</b>
                </div>
              </div>
              <Button onClick={() => onInspect(c)}>{copy.desk.inspect}</Button>
            </>
          ) : (
            <Empty>{copy.opportunities.empty}</Empty>
          )
        }
      </Waiting>
    </Panel>
  );
}

function AgentBoard({ runs, snapshot, error }: { runs: Schemas['Run'][] | undefined; snapshot: Schemas['RunSnapshot'] | undefined; error?: string }) {
  const roles = snapshot?.role_states;
  return (
    <Panel label={copy.desk.activity} actions={<a className="w-link" href="#room">{copy.desk.candles}</a>}>
      {runs && !runs.length ? (
        <Empty>No agents have run yet. Start a research run to see each role report here.</Empty>
      ) : (
        <Waiting data={roles} error={error}>
          {(list) => (
            <Board label={copy.desk.activity}>
              {list.map((r) => {
                const done = r.phase === 'Complete';
                const shown = r.index >= 1 && r.index <= 3 ? copy.desk.roles[r.index - 1] : undefined;
                return (
                  <BoardRow
                    key={r.role}
                    time={String(r.index + 1).padStart(2, '0')}
                    subject={r.name}
                    detail={done && shown ? shown[1] : r.one_line}
                    status={ROLE_PHASE[r.phase] ?? 'scheduled'}
                    statusLabel={done ? copy.desk.done : r.phase}
                  />
                );
              })}
            </Board>
          )}
        </Waiting>
      )}
    </Panel>
  );
}

function RecentRuns({ runs, tz }: { runs: Schemas['Run'][] | undefined; tz: string | undefined }) {
  const { errors } = useStore();
  return (
    <Panel label="Recent runs" actions={<a className="w-link" href="#orders">{names.orders}</a>}>
      <Waiting data={runs} error={errors.runs}>
        {(list) =>
          list.length ? (
            <Board label="Recent runs">
              {newestFirst(list)
                .slice(0, 5)
                .map((r) => (
                  <BoardRow
                    key={r.run_id}
                    time={timeOf(r.created_at, tz)}
                    subject={`${r.display_id} · ${r.mandate_name ?? r.fixture}`}
                    detail={r.status + (r.reason ? ' · ' + r.reason : '')}
                    status={RUN_BOARD[r.status].status}
                    statusLabel={RUN_BOARD[r.status].word}
                  />
                ))}
            </Board>
          ) : (
            <EmptyNote>No runs yet. Choose New research run to send the agents out on a fixture session.</EmptyNote>
          )
        }
      </Waiting>
    </Panel>
  );
}

function RecentActivity({ tz }: { tz: string | undefined }) {
  const { activity, errors } = useStore();
  return (
    <Panel label="Recent activity">
      <Waiting data={activity} error={errors.activity}>
        {(items) =>
          items.length ? (
            <ul className="w-feed">
              {[...items]
                .sort((a, b) => Date.parse(b.time) - Date.parse(a.time))
                .slice(0, 6)
                .map((a, i) => (
                  <li key={a.time + i}>
                    <time dateTime={a.time}>{dateTimeOf(a.time, tz)}</time>
                    <span>
                      <b>{a.kind}</b>
                      {a.message}
                    </span>
                  </li>
                ))}
            </ul>
          ) : (
            <EmptyNote>Nothing has happened in this workspace yet.</EmptyNote>
          )
        }
      </Waiting>
    </Panel>
  );
}

export function Desk() {
  const { summary: s, prefs, candidates, runs, errors } = useStore();
  const [sym, setSym] = useState<string | null>(null);
  const [newRun, setNewRun] = useState(false);
  const tz = prefs?.timezone;
  const latest = runs ? newestFirst(runs)[0] : undefined;
  const snapshot = useQuery(latest?.run_id, () => api.getRunSnapshot({ runId: latest!.run_id }), runs);
  const skel = <span className="d-skel" style={{ width: 90, height: 22 }} aria-label={copy.common.loading} />;
  const board = latest ? RUN_BOARD[latest.status] : undefined;
  return (
    <>
      <PageHead
        title={names.desk}
        lede={s?.session_label}
        actions={
          <>
            <LinkButton href="#room">{copy.desk.candles}</LinkButton>
            <Button kind="primary" onClick={() => setNewRun(true)}>
              {copy.desk.newRun}
            </Button>
          </>
        }
      />
      {prefs?.show_exposure_alerts && s?.partial_fill_unprotected ? (
        <Notice tone="plan">
          <span>
            {copy.desk.partial}
            <a className="w-link" href="#orders">
              {copy.desk.inspectPosition}
            </a>
          </span>
        </Notice>
      ) : null}
      {errors.summary && !s ? <Notice tone="loss">{errors.summary}</Notice> : null}
      <div className="w-strip">
        <StatusStrip label="Account and live run">
          <Stat label={copy.desk.equity} value={s ? <Money value={s.equity} /> : skel} note={copy.desk.equityFoot} />
          <Stat label={copy.desk.cash} value={s ? <Money value={s.available} /> : skel} note={s ? formatUsd(s.reserved) + copy.desk.reserved : undefined} />
          <Stat
            label={copy.desk.net}
            value={s ? <Money value={s.net_trade_contribution} signed /> : skel}
            note={s ? s.closed_trades + copy.desk.closedTrades : undefined}
          />
          <Stat label={copy.desk.mandates} value={s ? s.active_mandates : skel} note={s ? copy.desk.configured(s.configured_mandates) : undefined} />
          <Stat
            label="Latest run"
            tone={board && (board.status === 'in-flight' ? 'live' : board.status === 'delayed' || board.status === 'boarding' ? 'plan' : undefined)}
            value={runs ? (latest ? latest.display_id : copy.common.dash) : skel}
            note={latest ? `${board!.word} · ${latest.status}` : runs ? 'No runs yet' : undefined}
          />
        </StatusStrip>
      </div>
      <div className="w-grid">
        <div className="w-stack">
          <RouteCard run={latest} snapshot={snapshot.data} error={snapshot.error ?? errors.runs} loading={!runs && !errors.runs} />
          <EquityPlot />
          <Panel title={copy.desk.radar} actions={<a className="w-link" href="#opportunities">{copy.desk.viewAll}</a>} flush>
            <Waiting data={candidates} error={errors.candidates}>
              {(o) => (o.items.length ? <CandidatesTable list={o.items.slice(0, 3)} onInspect={(c) => setSym(c.sym)} /> : <EmptyNote>{copy.opportunities.empty}</EmptyNote>)}
            </Waiting>
          </Panel>
        </div>
        <div className="w-stack">
          <Featured onInspect={(c) => setSym(c.sym)} />
          <AgentBoard runs={runs} snapshot={snapshot.data} error={snapshot.error ?? errors.runs} />
          <RecentRuns runs={runs} tz={tz} />
          <RecentActivity tz={tz} />
        </div>
      </div>
      <CandidateDialog sym={sym} onClose={() => setSym(null)} />
      <NewRunDialog open={newRun} onClose={() => setNewRun(false)} />
    </>
  );
}
