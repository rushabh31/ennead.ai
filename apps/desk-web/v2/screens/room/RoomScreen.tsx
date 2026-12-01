/** The live trade view (Agent Room): the route chart, agent lanes and commentary, and the agent board. */
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { api, type Schemas } from '../../../src/api/client';
import { isTerminal, numericBars, rankOf, sharesAt, tapeEvents, type Snapshot } from '../../../src/room/model';
import { alignTape, setUi, stopReplay, useUi } from '../../../src/room/uiState';
import { useRun } from '../../../src/room/useRun';
import { useStore } from '../../../src/state/store';
import { clockAt, dt } from '../../../src/ui/format';
import { Button, Empty, Money, Notice, Panel, Pill, Select, Skeleton, Stat, StatusStrip, Tabs, formatUsd } from '../../design/primitives';
import { Commentary } from './Commentary';
import { fmt2, parseDec } from './dec';
import { useLoadOnce } from './load';
import { NewRunDialog } from './NewRunDialog';
import { formWord, fillsOf, levelsOf, nextWaypoint, phaseOf, positionAt, termsOf } from './plan';
import { ReviewDialog } from './ReviewDialog';
import { RoleAudit, runAnswers } from './RoleAudit';
import { laneOrder, rolesView } from './roles';
import { RouteChart } from './RouteChart';
import { AgentBoard, PlanCard, QuestionsPreview, StrategyPanel } from './SidePanels';
import { Scrubber, Transport } from './Transport';
import { ReceiptDialog } from '../workspace';
import './room.css';

const runNumber = (displayId: string) => Number(displayId.replace(/\D/g, ''));
type Pane = 'commentary' | 'board' | 'plan';

/** Visually hidden announcement of status changes. Empty until something changes. */
function useAnnouncement(snapshot: Snapshot | undefined): string {
  const [text, setText] = useState('');
  const previous = useRef<{ run: string; key: string } | undefined>(undefined);
  useEffect(() => {
    if (!snapshot) return;
    const { run, instrument, waiting_for } = snapshot;
    const next = { run: run.run_id, key: run.status + '|' + (waiting_for ?? '') };
    const last = previous.current;
    previous.current = next;
    if (!last || last.run !== next.run) setText('');
    else if (last.key !== next.key)
      setText([`${run.display_id} · ${instrument.symbol} · ${instrument.horizon}`, 'Status: ' + run.status, ...runAnswers(snapshot).map(([l, r]) => l + ': ' + r)].join('. '));
  }, [snapshot]);
  return text;
}

const STATUS_TONE: Partial<Record<Schemas['RunStatus'], 'plan' | 'live' | 'loss' | 'gain'>> = {
  'Review ready': 'plan',
  Researching: 'live',
  Accepted: 'live',
  'Partial fill': 'live',
  Open: 'live',
  Exiting: 'live',
  Declined: 'loss',
  Abstained: 'loss',
};

export default function RoomScreen() {
  const { runs, mandates, mode, prefs, errors } = useStore();
  const ui = useUi();
  const [newRun, setNewRun] = useState(false);
  const sorted = [...(runs ?? [])].sort((a, b) => runNumber(b.display_id) - runNumber(a.display_id));
  const wanted = ui.runId;
  const known = wanted !== null && (wanted === ui.startedRunId || sorted.some((r) => r.run_id === wanted));
  const runId = known ? wanted : sorted[0]?.run_id;
  const { snapshot, error, connected, updatedAt, applyClock } = useRun(runId, mode === 'paper', ui.reload);
  const announcement = useAnnouncement(snapshot);

  const run = snapshot?.run ?? sorted.find((r) => r.run_id === runId);
  const listed = sorted.map((r) => (r.run_id === run?.run_id ? run : r));
  if (run && !listed.includes(run)) listed.unshift(run);
  const unstated = run && !run.mandate_authority ? run.mandate_id : undefined;
  const mandate = useLoadOnce(
    () => (unstated ? api.getMandate({ mandateId: unstated }) : Promise.resolve(undefined)),
    [unstated, mandates],
  );
  const authority = run?.mandate_authority ?? mandate.data?.authority;
  const empty = runs && !runId;

  return (
    <div className="rm">
      <div className="rm-bar">
        <h1>Agent Room</h1>
        <label className="rm-run">
          <span>Run</span>
          <Select name="activeRun" aria-label="Run" value={runId ?? ''} onChange={(e) => setUi({ runId: e.target.value })}>
            {listed.map((r) => (
              <option key={r.run_id} value={r.run_id}>
                {r.display_id + ' · ' + r.status}
              </option>
            ))}
          </Select>
        </label>
        {run ? <Pill tone={STATUS_TONE[run.status] ?? 'neutral'}>{run.status}</Pill> : null}
        <span className="rm-sp" />
        <Button kind="secondary" onClick={() => setNewRun(true)} data-do="newRun">
          New research run
        </Button>
      </div>
      {connected ? null : <Notice tone="plan">{'Reconnecting to the event stream · last updated ' + dt(updatedAt, prefs?.timezone)}</Notice>}
      {error ? <Notice tone="loss">{error}</Notice> : null}
      {snapshot ? (
        <Room snapshot={snapshot} authority={authority} onClock={applyClock} />
      ) : error ? null : empty ? (
        <Panel>
          <Empty>No research runs yet. Start one to watch the team plan a trade.</Empty>
        </Panel>
      ) : errors?.runs && !runs ? (
        <Notice tone="loss">{errors.runs}</Notice>
      ) : (
        <Panel>
          <Skeleton lines={5} />
        </Panel>
      )}
      <div className="d-sr" role="status" aria-live="polite">
        {announcement}
      </div>
      <NewRunDialog open={newRun} onClose={() => setNewRun(false)} />
    </div>
  );
}

function Room({ snapshot, authority, onClock }: { snapshot: Snapshot; authority: Schemas['Authority'] | undefined; onClock: (c: Schemas['RunClock']) => void }) {
  const ui = useUi();
  const { run, clock, instrument } = snapshot;
  const [pane, setPane] = useState<Pane>('commentary');
  const [hover, setHover] = useState<number | null>(null);
  const [filter, setFilter] = useState<number | null>(null);
  const [auditOpen, setAuditOpen] = useState(false);
  const [reviewId, setReviewId] = useState<string | null>(null);
  const [receiptRun, setReceiptRun] = useState<string | undefined>();
  // a run that closes while it is on screen opens its receipt (the old room did this through useRun)
  const seen = useRef<{ run: string; status: string } | undefined>(undefined);
  useEffect(() => {
    const last = seen.current;
    seen.current = { run: run.run_id, status: run.status };
    if (last && last.run === run.run_id && last.status !== 'Closed' && run.status === 'Closed') setReceiptRun(run.run_id);
  }, [run.run_id, run.status]);

  useLayoutEffect(() => {
    alignTape(run.run_id);
    setFilter(null);
  }, [run.run_id]);
  // leaving the room ends a client replay
  useEffect(() => stopReplay, []);

  const events = tapeEvents(snapshot.events);
  const bars = numericBars(snapshot.bars);
  const rank = rankOf(snapshot, events);
  const finished = isTerminal(run.status);
  const aligned = ui.tapeRun === run.run_id;
  const replaying = aligned && ui.replaying;
  const pausedReplay = aligned && ui.pausedReplay;
  const inspect = aligned ? ui.inspect : null;
  const end = replaying || pausedReplay ? Math.min(ui.history, rank) : rank;
  const i = Math.min(inspect ?? end, end);
  const known = events.filter((e) => e.bar <= end);
  const same = known.filter((e) => e.bar === i);
  const chosen = same.find((e) => e.seq === ui.selected) ?? same[same.length - 1];
  const needsReview = run.status === 'Review ready' && authority !== 'auto_paper';

  const fills = fillsOf(events);
  const levels = levelsOf(snapshot);
  const phase = phaseOf(snapshot);
  const at = positionAt(fills, i);
  const now = positionAt(fills, end);
  const price = snapshot.bars[i]?.close ?? null;
  const open0 = snapshot.bars[0]?.open ?? null;
  const since = price && open0 ? fmt2(parseDec(price)! - parseDec(open0)!) : null;
  const terms = termsOf(levels);
  // the trade result is the server's, read from the receipt once the run has closed
  const receipt = useLoadOnce(
    () => (run.status === 'Closed' ? api.getRunReceipt({ runId: run.run_id }) : Promise.resolve(undefined)),
    [run.run_id, run.status, snapshot.last_seq],
  );
  const result = run.status === 'Closed' ? receipt.data : undefined;
  const rows = rolesView(snapshot, events, end, levels, now);
  const live = !finished && !clock.paused && clock.awaiting !== 'approval';

  const onBar = (bar: number) => {
    setFilter((f) => (f === bar ? null : bar));
    setUi({ inspect: bar, selected: null });
  };
  const timeLimit = levels.timeBar !== null ? clockAt(Math.min(levels.timeBar, snapshot.bars.length - 1)) : '—';
  const panes: { key: Pane; label: string }[] = [
    { key: 'commentary', label: 'Commentary' },
    { key: 'board', label: 'Board' },
    { key: 'plan', label: 'Plan' },
  ];

  return (
    <div className="rm-view" data-pane={pane}>
      <div className="rm-strip">
        <StatusStrip label="Trade status">
          <Stat
            label={`${instrument.symbol} · ${instrument.name}`}
            value={price ? formatUsd(price) : '—'}
            note={since ? <><Money value={since} signed /> since open · {clockAt(i)} ET</> : undefined}
          />
          {run.status === 'Closed' ? (
            <Stat
              label="Trade result"
              value={result ? <Money value={result.net_contribution} signed /> : '—'}
              note={result ? `Net, from the receipt · gross ${formatUsd(result.gross_realized)}` : 'Reading the receipt'}
            />
          ) : (
            <Stat label="Open gain" value="—" note="Shown after close on the receipt" />
          )}
          <Stat label="Position" value={at.held > 0 ? `${at.held} sh` : at.bought > 0 ? 'Flat' : 'No position'} />
          <Stat label="Next waypoint" tone="plan" value={nextWaypoint(phase, levels, now)} />
          <Stat label="Arrival by" value={timeLimit} note={levels.timeBar !== null ? 'Time limit' : 'Set with the plan'} />
        </StatusStrip>
      </div>

      <div className="rm-grid">
        <div className="rm-left">
          <Panel
            label={`Route · Plan ${run.display_id}`}
            actions={
              <span className="rm-head-actions">
                <Pill tone={levels.form === 'none' ? 'neutral' : 'plan'}>{formWord(levels.form, run.status === 'Closed')}</Pill>
                <Transport snapshot={snapshot} ui={ui} rank={rank} finished={finished} needsReview={needsReview} onReview={() => run.decision_id && setReviewId(run.decision_id)} onClock={onClock} />
              </span>
            }
          >
            <RouteChart
              symbol={instrument.symbol}
              bars={bars}
              count={snapshot.bars.length}
              events={known}
              fills={fills.filter((f) => f.bar <= end)}
              end={end}
              selected={i}
              hover={hover}
              filter={filter}
              levels={levels}
              position={now}
              stopLoss={levels.plannedLoss}
              live={live}
              closed={run.status === 'Closed'}
              lanes={laneOrder(rows)}
              onBar={onBar}
            />
            <Scrubber end={end} i={i} shares={sharesAt(events, i)} />
          </Panel>

          <div className="rm-tabs">
            <Tabs label="Trade detail" tabs={panes} value={pane} onChange={setPane} />
          </div>
          <div data-pane="commentary">
            <Commentary
              events={known}
              chosen={chosen}
              filter={filter}
              following={inspect === null}
              pins={run.profile_pins}
              onHover={setHover}
              onClearFilter={() => setFilter(null)}
            />
          </div>
        </div>

        <div className="rm-right">
          <div data-pane="board">
            <AgentBoard
              rows={rows}
              picked={ui.traceRole}
              onPick={(index) => {
                setUi({ traceRole: index });
                setAuditOpen(true);
                requestAnimationFrame(() => document.getElementById('rm-audit')?.scrollIntoView({ behavior: 'smooth', block: 'start' }));
              }}
            />
          </div>
          <div data-pane="plan" className="rm-stack">
            <PlanCard
              snapshot={snapshot}
              levels={levels}
              terms={terms}
              needsReview={needsReview}
              onReview={() => run.decision_id && setReviewId(run.decision_id)}
              terminal={finished}
              onReceipt={() => setReceiptRun(run.run_id)}
              answers={runAnswers(snapshot)}
            />
            <StrategyPanel snapshot={snapshot} levels={levels} events={known} />
            <QuestionsPreview />
          </div>
        </div>
      </div>

      <RoleAudit snapshot={snapshot} open={auditOpen} onToggle={setAuditOpen} />
      <ReceiptDialog runId={receiptRun} tradeId={undefined} onClose={() => setReceiptRun(undefined)} />
      <ReviewDialog decisionId={reviewId} now={clock.now} onClose={() => setReviewId(null)} onSwitch={setReviewId} />
    </div>
  );
}

