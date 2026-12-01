/** The Agent Room (mock `room` and `liveMarkup`): run picker, run head, trade view, transcript, your call and the plan. */
import { useEffect, useMemo, useRef, useState, type PointerEvent as ReactPointerEvent, type FocusEvent } from 'react';
import { api } from '../api/client';
import { startNewRun } from '../shell/newRun';
import { showReceipt } from '../components/ReceiptDialog';
import { announce, announceUnlessRecent } from '../shell/announce';
import { toast } from '../shell/toast';
import { useLoad } from '../state/hooks';
import { useStore } from '../state/store';
import { dt } from '../ui/format';
import { Btn, Empty, Icon, Notice, Select } from '../ui/primitives';
import { AgentTable } from './AgentTable';
import { Chart } from './Chart';
import { CaptionBar, Controls } from './Controls';
import { knownBar, normalize, tradeAt, type Ev, type RoomData } from './data';
import { CallCard, useCallCardFor } from './CallCard';
import { focusChart } from './Chart';
import { useCountdown } from './countdown';
import type { RoomView } from './uiState';
import type { ReactNode } from 'react';
import { openFlatten } from '../screens/book/FlattenDialog';
import { RunHead } from './RunHead';
import { Side } from './Side';
import { ViewSwitch } from './ViewSwitch';
import { views } from './viewSlots';
import { nextSpeed, useTape, type Speed } from './tape';
import { Lanes, Phases } from './Timeline';
import { Caption, Transcript } from './Transcript';
import { selectRunId, setUi, useUi } from './uiState';
import { useRun } from './useRun';
import type { Schemas } from '../api/client';

const runNumber = (displayId: string) => Number(displayId.replace(/\D/g, ''));

const WORKING = ['Partial fill', 'Open', 'Exiting'];

interface Hover {
  bar: number;
  ov: string;
  eid: number | null;
}
const hoverOf = (el: Element): Hover => ({
  bar: Number(el.getAttribute('data-hbar')),
  ov: el.getAttribute('data-hov') ?? '',
  eid: el.hasAttribute('data-eid') ? Number(el.getAttribute('data-eid')) : null,
});

export default function Room() {
  const { runs, mode, prefs, errors } = useStore();
  const ui = useUi();
  const sorted = [...(runs ?? [])].sort((a, b) => runNumber(b.display_id) - runNumber(a.display_id));
  const runId = selectRunId(runs, ui);
  const { snapshot, error, connected, updatedAt, applyClock } = useRun(runId, true, ui.reload, {
    // the room announces status changes itself; a run that closes opens its receipt
    onStatus: () => {},
    onClosed: (id) => showReceipt(id),
  });
  const [speed, setSpeed] = useState<Speed>(1);

  const current = snapshot?.run ?? sorted.find((r) => r.run_id === runId);
  const listed = sorted.map((r) => (r.run_id === current?.run_id ? current : r));
  if (current && !listed.includes(current)) listed.unshift(current);
  const empty = runs && !runId;
  useLoad(['orders']);

  return (
    <>
      <div className="roomtop">
        <label
          className="dim"
          style={{
            fontSize: '13px',
            display: 'flex',
            alignItems: 'center',
            gap: 8,
          }}
        >
          Run{' '}
          <Select
            key={mode + (runId ?? '') + '|' + listed.map((r) => r.run_id).join(',')}
            name="activeRun"
            options={listed.map((r) => [r.run_id, r.display_id + ' · ' + r.status] as const)}
            value={runId}
            onChange={(e) => setUi({ runId: e.target.value })}
          />
        </label>
        <ViewSwitch />
        <span className="grow" />
        <Btn label="New research run" action="newRun" style_="primary" onClick={startNewRun} />
      </div>
      {connected ? null : (
        <Notice>{'Reconnecting to the event stream · last updated ' + dt(updatedAt, prefs?.timezone)}</Notice>
      )}
      {error ? <Notice>{error}</Notice> : null}
      {snapshot && runId && !snapshot.bars.length ? (
        // a Market run before its first one-minute bar: nothing to chart yet
        <Notice>{`Waiting for the first one-minute bar of ${snapshot.instrument?.symbol ?? snapshot.run.market_symbol ?? 'the symbol'}.`}</Notice>
      ) : snapshot && runId ? (
        <RoomRun key={mode + runId} snapshot={snapshot} speed={speed} onSpeed={setSpeed} onClock={applyClock} />
      ) : error ? null : empty ? (
        <Empty>No research runs yet.</Empty>
      ) : (
        <Empty>{runs ? 'Loading…' : (errors?.runs ?? 'Loading…')}</Empty>
      )}
    </>
  );
}

interface RunProps {
  snapshot: Schemas['RunSnapshot'];
  speed: Speed;
  onSpeed: (s: Speed) => void;
  onClock: (c: Schemas['RunClock']) => void;
}

function RoomRun({ snapshot, speed: localSpeed, onSpeed, onClock }: RunProps) {
  const store = useStore();
  const d: RoomData = useMemo(() => normalize(snapshot), [snapshot]);
  const live = !d.ended;
  const { tape, patch, toggleFilter, toggleOpen, startReplay, pauseReplay } = useTape(d.rank, localSpeed);
  const [hover, setHover] = useState<Hover | null>(null);

  const known = knownBar(d, tape.mode === 'replay' ? tape.replayBar : null);
  const sh = tape.view === null ? known : Math.min(tape.view, known);
  const lastBar = d.bars.length - 1;
  const last = Math.min(sh, lastBar);
  const t = useMemo(() => tradeAt(d, sh), [d, sh]);
  const replay = tape.view !== null || tape.mode === 'replay';
  const serverPlaying = tape.mode === 'live' && live && !d.clock.paused && d.clock.awaiting === null;
  const playing = tape.mode === 'replay' ? tape.running : serverPlaying;
  const speed: Speed = tape.mode === 'live' && live ? d.clock.speed : localSpeed;

  // announce a status change once, like the mock's tick
  const seen = useRef({ status: d.status, pending: d.pending });
  useEffect(() => {
    const before = seen.current;
    seen.current = { status: d.status, pending: d.pending };
    if (before.status !== d.status) {
      announceUnlessRecent(d.displayId + ' ' + d.status);
      // a finished run adds a receipt and moves the book
      if (d.ended) void store.refetch(['runs', 'summary', 'orders', 'receipts', 'performance', 'equity']);
    }
    if (!before.pending && d.pending && d.proposal)
      announce(`The crew needs your decision on buying ${d.proposal.quantity} ${d.proposal.symbol}`);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [d.status, d.pending, d.displayId, d.proposal]);

  const vis = t.vis;
  const knownEvents = d.events.filter((e) => e.bar <= known);
  const capE: Ev | undefined = (tape.cap !== null && vis.find((e) => e.id === tape.cap && e.bar === sh)) || vis.at(-1);
  const ci = capE ? knownEvents.findIndex((e) => e.id === capE.id) : -1;
  const hovered: Ev | undefined = hover
    ? hover.eid !== null
      ? vis.find((e) => e.id === hover.eid)
      : (vis.filter((e) => e.bar === hover.bar).at(-1) ?? vis.filter((e) => e.bar <= hover.bar).at(-1))
    : undefined;
  const newer = d.events.filter((e) => e.bar > sh && e.bar <= known).length;

  const evStep = (dir: -1 | 1) => {
    const list = knownEvents;
    const i = capE ? list.findIndex((e) => e.id === capE.id) : -1;
    const target = list[Math.max(0, Math.min(list.length - 1, i + dir))];
    if (!target) return;
    patch({ cap: target.id, view: target.bar >= known ? null : target.bar });
  };

  const control = async (body: { action: 'pause' | 'resume' | 'speed'; speed?: Speed }) => {
    try {
      onClock(await api.controlRunClock({ runId: d.runId }, body));
    } catch (error) {
      toast(error instanceof Error ? error.message : String(error));
    }
  };

  const onPlay = () => {
    if (playing) {
      if (tape.mode === 'replay') pauseReplay();
      else void control({ action: 'pause' });
    } else if (d.ended) startReplay();
    else if (d.pending) toast('Approve or decline the proposal first.');
    else {
      patch({ view: null });
      void control({ action: 'resume' });
    }
  };
  const onSpeedClick = () => {
    const next = nextSpeed(speed);
    if (tape.mode === 'live' && live) void control({ action: 'speed', speed: next });
    else onSpeed(next);
  };

  // approve, decline, requote, busy, working and the stress limit: one implementation with the Desk (CallCard.tsx)
  const call = useCallCardFor(d)!;
  const roomView = useUi().roomView;
  // the handles: a pending decision on the live tape, in the Live view, not scrubbed or replaying
  const left = useCountdown(d.wall && d.pending ? (d.decisionExpiresAt ?? d.proposal?.expires_at) : null, d.skewMs);
  const handles = d.pending && !d.auto && left !== 0 && !call.expired && tape.mode === 'live' && tape.view === null && roomView === 'live';
  // a view switch clears the candle filter, and Story also returns to the latest bar (mock `roomView` click)
  const firstView = useRef(true);
  useEffect(() => {
    if (firstView.current) {
      firstView.current = false;
      return;
    }
    patch(roomView === 'story' ? { filter: null, view: null } : { filter: null });
    if (roomView !== 'live') setHover(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [roomView]);

  /** the review re-reads the journal itself when the cached row is from before the last fill (openFlatten) */
  const flatten = () =>
    openFlatten(d.snap.run.account_id, store.orders?.items.find((i) => i.run_id === d.runId) ?? { run_id: d.runId }, t.held);
  const canFlatten = WORKING.includes(d.status) && tape.mode === 'live' && t.held > 0;
  const playLabel = playing ? (
    <>
      <Icon k="pause" />
      Pause
    </>
  ) : d.ended ? (
    <>
      <Icon k="play" />
      {tape.pausedReplay ? 'Resume replay' : 'Replay the trade'}
    </>
  ) : d.pending ? (
    <>
      <Icon k="clock" />
      Waiting for your call
    </>
  ) : (
    <>
      <Icon k="play" />
      {d.status === 'Review ready' ? 'Continue' : 'Stream live'}
    </>
  );

  const over = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (roomView !== 'live') return;
    const el = e.target as Element;
    const h = el.closest('[data-hbar]');
    if (h && (h.closest('#tv') || h.closest('#feedList'))) setHover(hoverOf(h));
    else setHover(null);
  };
  const focus = (e: FocusEvent<HTMLDivElement>) => {
    if (roomView !== 'live') return;
    const h = (e.target as Element).closest?.('[data-hbar]');
    if (h && document.querySelector('#tv')) setHover(hoverOf(h));
  };

  return (
    <>
      <div id="roomLive" onPointerOver={over} onFocus={focus}>
        <RunHead
          d={d}
          sh={sh}
          known={known}
          held={t.held}
          replay={replay}
          playing={playing}
          canFlatten={canFlatten}
          onFlatten={() => void flatten()}
      />
        {d.market && d.dataLabel ? (
          <Notice cls={d.quoteBlocksEntry ? 'warn' : ''}>
            {d.dataLabel +
              (d.quoteIndicative
                ? ' · IEX quotes are indicative (one exchange, not the national best bid and offer): an approval is refused unless a fresh quote exists.'
                : '') +
              (d.quoteBlocksEntry ? ' · The newest quote would refuse a new entry (stale, one-sided or crossed).' : '')}
          </Notice>
        ) : null}
        {roomView !== 'live' ? (
          <OtherView
            view={roomView}
            d={d}
            known={known}
            sh={sh}
            replaying={replay}
            callCard={d.pending ? <CallCard {...call} context="room" /> : null}
            onScrub={(v) => {
              const k = Math.min(known, lastBar);
              const bar = Math.min(v, k);
              patch({ cap: null, view: bar >= k ? null : bar });
            }}
            onFollow={() => patch({ view: null, cap: null })}
            onPhase={(bar) => patch({ cap: null, view: bar >= known ? null : bar })}
            feedOpen={tape.open}
            feedHot={hover?.bar ?? null}
            onFeedOpen={toggleOpen}
          />
        ) : (
        <div className="roomgrid">
          <div className="stack">
            <section className="card" aria-label="Live trade view">
              <Phases
                phases={d.phases}
                slots={d.slots}
                label={d.label}
                sh={sh}
                known={known}
                onPhase={(bar) => patch({ cap: null, view: bar >= known ? null : bar })}
              />
              <div className="tv" id="tv" data-hl={hover?.ov ?? ''}>
                <Chart
                  d={d}
                  sh={sh}
                  filter={tape.filter}
                  hover={hover?.bar ?? null}
                  onCandle={toggleFilter}
                  neg={call.neg}
                  handles={handles}
                />
                <CaptionBar
                  body={<Caption e={hovered ?? capE} live={d.live} label={d.label} />}
                  canPrev={ci > 0}
                  canNext={ci >= 0 && ci < knownEvents.length - 1}
                  onStep={evStep}
                />
                <div className="sect">
                  <h3>Who is doing what</h3>
                  <div className="legend">
                    <span>
                      <i
                        className="sw lb-think"
                        style={
                          {
                            '--c': 'var(--sub)',
                            position: 'static',
                          } as React.CSSProperties
                        }
                      />
                      Thinking
                    </span>
                    <span>
                      <i className="sw" style={{ background: 'var(--sub)' }} />
                      Using a tool
                    </span>
                    <span>
                      <i
                        className="sw lb-wait"
                        style={
                          {
                            '--c': 'var(--accent)',
                            position: 'static',
                          } as React.CSSProperties
                        }
                      />
                      Waiting for you
                    </span>
                    <span>
                      <i
                        style={{
                          width: 14,
                          height: 2,
                          background: 'rgba(var(--ink),.3)',
                        }}
                      />
                      Done
                    </span>
                  </div>
                </div>
                <Lanes lanes={d.lanes} slots={d.slots} last={lastBar} sh={sh} filter={tape.filter} hover={hover?.bar ?? null} />
              </div>
              {/* a wall-clock (Market) run has no fixed session to scrub, pause or speed up */}
              {d.wall ? null : (
              <Controls
                known={known}
                last={last}
                knownEvents={knownEvents}
                playLabel={playLabel}
                playDisabled={d.pending && !playing}
                speed={speed}
                away={tape.view !== null}
                newer={newer}
                onScrub={(v) => {
                  const k = Math.min(known, lastBar);
                  const bar = Math.min(v, k);
                  patch({ cap: null, view: bar >= k ? null : bar });
                }}
                onPlay={onPlay}
                onSpeed={onSpeedClick}
                onFollow={() => patch({ view: null, cap: null })}
              />
              )}
            </section>
            <section className="card" aria-label="Transcript">
              <div className="cardhead">
                <div>
                  <h2>Transcript</h2>
                  <small>
                    Every line the crew said, newest first. Hover to find it on the chart. Click for the evidence.
                  </small>
                </div>
                {tape.filter !== null ? (
                  <button
                    type="button"
                    className="btn sm"
                    data-do="clearFilter"
                    id="clearFilter"
                    onClick={() => patch({ filter: null })}
                  >
                    Only {d.label(tape.filter)} ✕<span className="sr"> clear filter</span>
                  </button>
                ) : null}
              </div>
              <div className="feedwrap" id="feedList">
                <Transcript
                  d={d}
                  sh={sh}
                  filter={tape.filter}
                  open={tape.open}
                  hot={hover?.bar ?? null}
                  onOpen={toggleOpen}
                />
              </div>
            </section>
          </div>
          <div className="roomside">
            <Side {...call} sh={sh} t={t} />
          </div>
        </div>
        )}
      </div>
      <AgentTable d={d} known={known} />
    </>
  );
}

interface OtherProps {
  view: Exclude<RoomView, 'live'>;
  d: RoomData;
  known: number;
  sh: number;
  replaying: boolean;
  callCard: ReactNode | null;
  onScrub: (bar: number) => void;
  onFollow: () => void;
  onPhase: (bar: number) => void;
  feedOpen: number | null;
  feedHot: number | null;
  onFeedOpen: (id: number) => void;
}

/** D's Story, Crew and Evidence bodies (rulings §4), after the run head. */
function OtherView({ view, d, known, callCard, ...crew }: OtherProps) {
  if (view === 'story') return <views.StoryView d={d} known={known} callCard={callCard} />;
  if (view === 'team') return <views.CrewView d={d} known={known} {...crew} />;
  return (
      <views.EvidenceView
        d={d}
        known={known}
        onJump={(bar) => {
          // mock `evJump`: back to Live at that bar, the page scrolled to the top, focus on the chart
          setUi({ roomView: 'live' });
          crew.onPhase(bar);
          window.scrollTo?.(0, 0);
          setTimeout(focusChart, 0);
        }}
      />
  );
}
