/**
 * One run's live projection: snapshot, then the event stream while the run is active. Reads and the stream are
 * pinned to the current book (`environment`), so a run of the other book is a 404, never a mix.
 *
 * Self-contained on purpose: it imports nothing from the room or screen folders, so the Agent Room can be
 * rebuilt around it. A status change calls `options.onStatus(status, previous)` (default: a stage toast) and a
 * run that has just closed calls `options.onClosed(runId)` (the room opens the receipt there).
 *
 * One feed per run and book (R5-7): every component that follows the same run (the room, the desk's briefing and crew
 * feed, the shell's crew dots) shares one snapshot read and one event stream, so the UI's own reads stay well inside
 * the server's per-tenant rate limit. A read the server refuses (a 404 of the other book, a 409) is reported once and
 * not retried until the next reload.
 */
import { useCallback, useEffect, useRef, useSyncExternalStore } from 'react';
import { ApiError, apiX, readsCoolUntil, type Schemas } from '../api/client';
import { openRunStream } from '../api/sse';
import type { RoomSnapshot } from '../api/types';
import { toast } from '../shell/toast';
import { useStore, type Mode, type StoreKey } from '../state/store';
import { isTransient, onWritten, RETRY_MS, writeEpoch } from '../state/reads';
import { trackStream } from '../state/streams';
import { EVENT } from './events';

type Snapshot = Schemas['RunSnapshot'];

const TOASTED = new Set(['Accepted', 'Partial fill', 'Open', 'Exiting', 'Declined']);
const REFRESH_MS = 250;
/** a screen that joins a feed read within this long reuses its snapshot (the stream keeps it current) */
const JOIN_FRESH_MS = 5_000;
/** economic events (orders, fills, exits, flatten) move the account: what they change is invalidated at once */
// protection.* (the stop's confirmed coverage) and position.* change what Positions & orders shows too
const ECONOMIC = /^(order|fill|exit|flatten|protection|position)\./;
/** what an economic event changes */
export const ECONOMIC_KEYS: StoreKey[] = ['summary', 'orders', 'activity'];
/** a receipt revision published (a pending fee or model invoice booked after the run closed) changes these */
export const RECEIPT_KEYS: StoreKey[] = ['receipts', 'orders', 'summary', 'performance', 'activity'];
export const RECEIPT_PUBLISHED = EVENT.receiptPublished;
/** what a run status change changes */
export const STATUS_KEYS: StoreKey[] = ['runs', 'summary', 'orders', 'activity'];
const isTerminal = (status: string): boolean => ['Closed', 'Declined', 'Abstained'].includes(status);

/** Last status seen per run, across mounts: a status change is announced once. */
const seenStatus = new Map<string, string>();
export const resetRunStatus = (): void => seenStatus.clear();

/** New events fold into the old ones by seq; a stale or rewound read never moves the run or clock back. */
export function mergeSnapshot(previous: Snapshot | undefined, next: Snapshot): Snapshot {
  if (!previous || previous.run.run_id !== next.run.run_id) return next;
  const bySeq = new Map([...previous.events, ...next.events].map((e) => [e.seq, e]));
  const events = [...bySeq.values()].sort((a, b) => a.seq - b.seq);
  // the transcript only comes with a snapshot: keep the rows an older read had, the newer read wins by seq
  const rows = new Map([...(previous.transcript ?? []), ...(next.transcript ?? [])].map((r) => [r.seq, r]));
  const transcript = [...rows.values()].sort((a, b) => a.seq - b.seq);
  const stale = next.last_seq < previous.last_seq;
  const rewound = stale || (isTerminal(previous.run.status) && !isTerminal(next.run.status));
  return {
    ...next,
    events,
    ...(transcript.length ? { transcript } : {}),
    last_seq: Math.max(previous.last_seq, next.last_seq),
    run: rewound ? previous.run : next.run,
    clock: rewound || next.clock.bar < previous.clock.bar ? previous.clock : next.clock,
  };
}

/** Nothing more will arrive. A closed run still gets its outcome review after the status turns. */
const complete = ({ run, events }: Snapshot): boolean =>
  isTerminal(run.status) && (run.status !== 'Closed' || events.some((e) => e.tape && e.display?.kind === 'Review'));

export interface UseRunOptions {
  /** a status change (not the first read of a run) */
  onStatus?: (status: string, previous: string) => void;
  /** the run has just turned Closed */
  onClosed?: (runId: string) => void;
  /** reads the feed without taking part in status callbacks or toasts (the shell's crew dots) */
  passive?: boolean;
}

interface State {
  snapshot?: Snapshot;
  error?: string;
  connected: boolean;
  updatedAt: Date;
}

interface Feed {
  key: string;
  state: State;
  current?: Snapshot;
  listeners: Set<() => void>;
  subscribers: Set<{ current: UseRunOptions }>;
  /** invalidates store keys of the feed's book (the store re-reads what is shown) */
  refetch: { current: (keys: StoreKey[]) => Promise<void> };
  load: () => Promise<void>;
  /** when the last snapshot arrived (ms since the epoch) */
  loadedAt: number;
  /** `writeEpoch()` when the last snapshot read started */
  loadedEpoch: number;
  publish: (next: Snapshot) => void;
  stop: () => void;
}

const feeds = new Map<string, Feed>();

// a write of the person (the store re-reads after each) can change a followed run's gate (a mandate paused or resumed,
// a limit edited): the snapshot of every run a screen on view follows is read again, whenever the write lands
onWritten(() => {
  for (const feed of feeds.values()) if ([...feed.subscribers].some((o) => !o.current.passive)) void feed.load();
});

function createFeed(runId: string, environment: Mode, refetch: Feed['refetch']): Feed {
  let alive = true;
  /** closes the stream and removes it from the registry a mode switch empties */
  let release: (() => void) | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let retry: ReturnType<typeof setTimeout> | undefined;
  let loading: Promise<void> | undefined;
  const feed: Feed = {
    key: environment + '|' + runId,
    state: { connected: true, updatedAt: new Date() },
    listeners: new Set(),
    subscribers: new Set(),
    refetch,
    loadedAt: 0,
    loadedEpoch: -1,
    load: () => (loading ??= load().finally(() => (loading = undefined))),
    publish,
    stop,
  };
  const set = (change: (s: State) => State) => {
    feed.state = change(feed.state);
    feed.listeners.forEach((l) => l());
  };
  const closeStream = () => {
    release?.();
    release = undefined;
  };

  function publish(next: Snapshot) {
    feed.current = next;
    set((s) => ({ ...s, snapshot: next, error: undefined, updatedAt: new Date() }));
    const { run_id, status } = next.run;
    const previous = seenStatus.get(run_id);
    seenStatus.set(run_id, status);
    if (previous === undefined || previous === status) return;
    const active = [...feed.subscribers].map((o) => o.current).filter((o) => !o.passive);
    if (active.some((o) => o.onStatus)) active.forEach((o) => o.onStatus?.(status, previous));
    else if (active.length && TOASTED.has(status)) toast(status);
    if (status === 'Closed') active.forEach((o) => o.onClosed?.(run_id));
    void feed.refetch.current(STATUS_KEYS);
  }

  async function load() {
    try {
      const epoch = writeEpoch();
      const next = await apiX.getRunSnapshot(runId, environment);
      feed.loadedEpoch = epoch;
      if (!alive) return;
      feed.loadedAt = Date.now();
      publish(mergeSnapshot(feed.current, next));
      follow();
    } catch (error) {
      if (!alive) return;
      set((s) => ({ ...s, error: error instanceof ApiError ? error.message : String(error) }));
      // a passing failure (429, unreachable, 5xx) is read again by itself: after Retry-After for a 429 (the client's
      // cool-down), else after RETRY_MS; a refusal (404 of the other book, 409) stays until the next reload
      if (isTransient(error)) {
        clearTimeout(retry);
        retry = setTimeout(() => void feed.load(), Math.max(readsCoolUntil() - Date.now(), RETRY_MS));
      }
    }
  }

  /** role states, decision and spend are not streamed: reload them shortly after new events */
  const refreshSoon = () => {
    timer ??= setTimeout(() => {
      timer = undefined;
      void feed.load();
    }, REFRESH_MS);
  };

  const update = (change: (s: Snapshot) => Snapshot) => {
    if (alive && feed.current) publish(change(feed.current));
  };

  function follow() {
    const snapshot = feed.current!;
    if (complete(snapshot)) closeStream();
    else
      release ??= trackStream(
        openRunStream(
          runId,
          snapshot.last_seq,
          {
            onEvent: (event) => {
              update((s) => mergeSnapshot(s, { ...s, events: [event], last_seq: event.seq }));
              refreshSoon();
              // the account moved: the summary and the journal are stale from this moment, wherever the person is (the
              // store marks them at once and re-reads what is on screen; nothing here waits on a timer)
              const type = (event as { type?: string }).type ?? '';
              if (ECONOMIC.test(type)) void feed.refetch.current(ECONOMIC_KEYS);
              if (type === RECEIPT_PUBLISHED) void feed.refetch.current(RECEIPT_KEYS);
            },
            onClock: (clock) => {
              const advanced = clock.bar > (feed.current?.clock.bar ?? -1);
              update((s) => ({ ...s, clock }));
              // a wall-clock run's new minute brings a bar only a snapshot carries: read it (fixture runs send all bars)
              if (clock.clock_kind === 'wall' && advanced) refreshSoon();
            },
            onRun: (run) => {
              const changed = run.status !== feed.current?.run.status;
              update((s) => ({ ...s, run: { ...s.run, ...run } }));
              if (changed) {
                // invalidated now, not after the snapshot read below (a feed stopped meanwhile drops that read)
                void feed.refetch.current(STATUS_KEYS);
                if (feed.current && complete(feed.current)) closeStream();
                void feed.load();
              }
            },
            onConnection: (connected) => alive && set((s) => ({ ...s, connected })),
            onReset: () => {
              closeStream();
              feed.current = undefined;
              void feed.load();
            },
          },
          environment,
        ),
      );
  }

  function stop() {
    alive = false;
    clearTimeout(timer);
    clearTimeout(retry);
    closeStream();
  }
  return feed;
}

/** Joins (or starts) the feed of a run; the returned function leaves it, and the last one out stops it. */
function join(runId: string, environment: Mode, options: { current: UseRunOptions }, refetch: Feed['refetch']) {
  const key = environment + '|' + runId;
  let feed = feeds.get(key);
  if (!feed) {
    feed = createFeed(runId, environment, refetch);
    feeds.set(key, feed);
  }
  feed.subscribers.add(options);
  // a screen that mounts reads the run again unless the feed was read moments ago and nothing was written since (the
  // stream keeps a followed run current; a pause or a limit edit elsewhere changes its gate); concurrent joins share one read
  if (Date.now() - feed.loadedAt >= JOIN_FRESH_MS || feed.loadedEpoch !== writeEpoch()) void feed.load();
  const joined = feed;
  return {
    feed: joined,
    leave() {
      joined.subscribers.delete(options);
      if (joined.subscribers.size) return;
      joined.stop();
      if (feeds.get(key) === joined) feeds.delete(key);
    },
  };
}

const IDLE: State = { connected: true, updatedAt: new Date(0) };
const noop = () => () => {};

/**
 * `snapshot` is the Vector-era type (kept for the screens not ported yet); `room` is the same object typed with the
 * Ennead projection (crew, lanes, phases, votes, dissents, plan, quote, pnl_by_bar, spend_by_bar). Reads and the
 * stream are pinned to the current book (`environment`), so a run of the other book is a 404, never a mix.
 */
export function useRun(runId: string | undefined, enabled: boolean, reload: number, options: UseRunOptions = {}) {
  const store = useStore();
  const environment = store.mode;
  const callbacks = useRef(options);
  callbacks.current = options;
  // what the stream reports invalidates the shared cache of this book (store.invalidate); a store without it re-reads
  const refetch = useRef<(keys: StoreKey[]) => Promise<void>>(store.refetch);
  refetch.current = store.invalidate ? (keys) => store.invalidate!(keys, environment) : store.refetch;
  const key = runId && enabled ? environment + '|' + runId : '';

  const subscribe = useCallback(
    (listener: () => void) => {
      if (!key) return noop();
      const { feed, leave } = join(runId!, environment, callbacks, refetch);
      feed.listeners.add(listener);
      listener();
      return () => {
        feed.listeners.delete(listener);
        leave();
      };
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [key],
  );
  const state = useSyncExternalStore(
    subscribe,
    () => (key ? (feeds.get(key)?.state ?? IDLE) : IDLE),
    () => IDLE,
  );

  // a reload asked by the caller (a new run started, an approval) reads the snapshot again
  const firstReload = useRef(reload);
  useEffect(() => {
    if (reload === firstReload.current) return;
    firstReload.current = reload;
    if (key) void feeds.get(key)?.load();
  }, [reload, key]);

  const applyClock = useCallback(
    (clock: Schemas['RunClock']) => {
      const feed = key ? feeds.get(key) : undefined;
      if (feed?.current) feed.publish({ ...feed.current, clock });
    },
    [key],
  );

  const matches = state.snapshot?.run.run_id === runId;
  const snapshot = matches ? state.snapshot : undefined;
  return {
    ...state,
    error: key ? state.error : undefined,
    snapshot,
    room: snapshot as RoomSnapshot | undefined,
    applyClock,
  };
}
