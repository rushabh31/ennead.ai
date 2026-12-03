/**
 * One shared cache for the reads that are not store keys (live access of the admin slice, guards, journal, model
 * capabilities, health, equity ranges, market universes). Each resource has one entry by key: sibling components
 * share it, a screen opened again within `FRESH_MS` reuses it instead of reading again, concurrent readers share
 * one request, and a failed read keeps the last good data (marked by `error`) so nothing goes blank.
 */
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { api, onClientReset, readsCoolUntil } from '../api/client';
import type { Discovery } from '../api/types';

/** A read younger than this is served from the cache when a screen mounts or is opened again. */
export const FRESH_MS = 15_000;
/** `maxAgeMs` of a read made each time a dialog opens: never reused across opens, shared by concurrent readers */
export const ON_OPEN = 1;
/** how soon a failed shared read is tried again (a 429 additionally waits out Retry-After in the client) */
export const RETRY_MS = 5_000;

export interface ReadState<T> {
  data?: T;
  error?: string;
  /** the failure is passing (unreachable, 429, 5xx): the read is tried again by itself */
  transient?: boolean;
  /** when the last read failed (ms since the epoch) */
  failedAt?: number;
  /** the last read was refused by the server's rate limit (429): it is retried once Retry-After has passed */
  limited?: boolean;
  /** when `data` was received (ms since the epoch), 0 before */
  at: number;
}

interface Entry {
  state: ReadState<unknown>;
  inflight?: Promise<void>;
  /** one forced read queued behind the read in flight: a burst of invalidations costs one more read */
  trailing?: Promise<void>;
  listeners: Set<() => void>;
  /** the last loader, so an invalidation can re-read what is on screen */
  load?: () => Promise<unknown>;
}

const entries = new Map<string, Entry>();
const EMPTY: ReadState<unknown> = { at: 0 };

const entryOf = (key: string): Entry => {
  let e = entries.get(key);
  if (!e) entries.set(key, (e = { state: EMPTY, listeners: new Set() }));
  return e;
};

/** Test seam: forgets every cached read. */
export function resetReads(): void {
  entries.clear();
  writes = 0;
  notifiedAt = -Infinity;
  clearTimeout(trailingNotify);
  trailingNotify = undefined;
}

let writes = 0;
/**
 * Counts the person's writes (every forced store read follows one). Reads that the freshness window would otherwise
 * reuse, such as a run's snapshot whose gate a pause elsewhere changed, compare it with the count of their last read.
 */
export const writeEpoch = (): number => writes;
const writtenListeners = new Set<() => void>();
/** What follows a write (the account reads re-read, followed snapshots reloaded): at once, then at most once more per window. */
const WRITE_COALESCE_MS = 2_000;
let notifiedAt = -Infinity;
let trailingNotify: ReturnType<typeof setTimeout> | undefined;
const notifyWritten = () => {
  notifiedAt = Date.now();
  invalidateReads(...ACCOUNT_READS);
  writtenListeners.forEach((l) => l());
};
export const markWritten = (): void => {
  writes++;
  // the first write re-reads at once (a person's action shows its effect immediately); forced reads that follow within
  // the window (a screen re-reading after a burst) merge into one trailing round
  if (trailingNotify) return;
  const wait = notifiedAt + WRITE_COALESCE_MS - Date.now();
  if (wait <= 0) notifyWritten();
  else
    trailingNotify = setTimeout(() => {
      trailingNotify = undefined;
      notifyWritten();
    }, wait);
};
/** Listens to the person's writes (a run's gate can change with any of them: a pause, a limit edit, a resume). */
export function onWritten(listener: () => void): () => void {
  writtenListeners.add(listener);
  return () => void writtenListeners.delete(listener);
}
onClientReset(resetReads);

/** Drops the cached reads whose key starts with `prefix` (they change only when something was published). */
/**
 * Drops the freshness of the cached reads whose key starts with one of `prefixes`; the ones a mounted component shows
 * are read again now, the rest when next shown.
 */
export function invalidateReads(...prefixes: string[]): void {
  for (const [key, e] of entries) {
    if (!prefixes.some((p) => key.startsWith(p))) continue;
    e.state = { ...e.state, at: 0 };
    // a read that failed keeps saying so until its own retry (useSharedRead), rather than being replaced at once
    if (e.listeners.size && e.load && !e.state.error) void fetchRead(key, e.load, 0);
  }
}

/**
 * Shared reads that follow the account (what needs the person, the equity chart, the activity count): a person's
 * write or a run event can change them, so they are invalidated with the store's keys.
 */
export const ATTENTION_READ = 'attention:';
export const ACCOUNT_READS = [ATTENTION_READ, 'equity:', 'activity-total'];

/**
 * Reads `key` unless a read younger than `maxAgeMs` is cached (0 forces a read). Concurrent calls share one
 * request. Resolves when the entry is current; never rejects (the error is in the entry).
 */
export function fetchRead<T>(key: string, load: () => Promise<T>, maxAgeMs = FRESH_MS, retryMs = RETRY_MS): Promise<void> {
  const e = entryOf(key);
  // a forced read (after a write) must not be answered by a read that started before the write
  if (e.inflight && maxAgeMs > 0) return e.inflight;
  if (e.inflight)
    return (e.trailing ??= e.inflight.then(() => {
      e.trailing = undefined;
      return fetchRead(key, load, 0);
    }));
  if (maxAgeMs > 0 && e.state.at && Date.now() - e.state.at < maxAgeMs && !e.state.error) return Promise.resolve();
  // a read that just failed is not repeated by every component that mounts: the retry timer tries it again
  if (maxAgeMs > 0 && e.state.error && Date.now() - (e.state.failedAt ?? 0) < retryMs) return Promise.resolve();
  const publish = (state: ReadState<unknown>) => {
    e.state = state;
    e.listeners.forEach((l) => l());
  };
  const run: Promise<void> = load().then(
    (data) => {
      e.inflight = undefined;
      publish({ data, at: Date.now() });
    },
    (error: unknown) => {
      e.inflight = undefined;
      publish({ ...e.state, error: error instanceof Error ? error.message : String(error), transient: isTransient(error), failedAt: Date.now(), limited: (error as { status?: unknown })?.status === 429 });
    },
  );
  e.inflight = run;
  e.load = load;
  return run;
}

/** A failure that a later identical read may not hit: unreachable, rate-limited or a server error. */
export const isTransient = (error: unknown): boolean => {
  const status = (error as { status?: unknown })?.status;
  return typeof status === 'number' && (status === 0 || status === 429 || status >= 500);
};

/** Puts a value the server just returned (a save's answer) into the cache as a fresh read; readers update at once. */
export function setRead<T>(key: string, data: T): void {
  const e = entryOf(key);
  e.state = { data, at: Date.now() };
  e.listeners.forEach((l) => l());
}

export const peekRead = <T>(key: string): ReadState<T> => (entries.get(key)?.state ?? EMPTY) as ReadState<T>;

/**
 * A shared read for a component: reads on mount unless fresh, re-reads with `reload()` (forced, after a write).
 * `key` undefined reads nothing. A failed read keeps the last good data; the next successful read clears the error.
 */
export function useSharedRead<T>(key: string | undefined, load: () => Promise<T>, maxAgeMs = FRESH_MS, retryMs = RETRY_MS) {
  const latest = useRef(load);
  latest.current = load;
  const subscribe = useCallback(
    (listener: () => void) => {
      if (!key) return () => {};
      const e = entryOf(key);
      e.listeners.add(listener);
      return () => void e.listeners.delete(listener);
    },
    [key],
  );
  const state = useSyncExternalStore(subscribe, () => (key ? (entries.get(key)?.state ?? EMPTY) : EMPTY)) as ReadState<T>;
  useEffect(() => {
    if (key) void fetchRead(key, () => latest.current(), maxAgeMs, retryMs);
  }, [key, maxAgeMs, retryMs]);
  // a failed read is retried on its own while the component is mounted: a 429 once its Retry-After (plus the client's
  // jitter) has passed, any other passing failure after `retryMs`
  const failed = !!state.error && !!state.transient;
  const retryAt = failed ? (state.limited ? Math.max(readsCoolUntil(), (state.failedAt ?? 0) + 250) : (state.failedAt ?? 0) + retryMs) : 0;
  useEffect(() => {
    if (!key || !failed) return;
    const timer = setTimeout(() => void fetchRead(key, () => latest.current(), 0), Math.max(0, retryAt - Date.now()));
    return () => clearTimeout(timer);
  }, [key, failed, state, retryAt]);
  // the seconds until that retry, ticking while it waits (for a "Retrying in N s" notice)
  const [, tick] = useState(0);
  useEffect(() => {
    if (!failed) return;
    const timer = setInterval(() => tick((n) => n + 1), 1000);
    return () => clearInterval(timer);
  }, [failed]);
  const retryIn = failed ? Math.max(0, Math.ceil((retryAt - Date.now()) / 1000)) : undefined;
  const reload = useCallback(() => (key ? fetchRead(key, () => latest.current(), 0) : Promise.resolve()), [key]);
  return { ...state, retryIn, reload };
}

/** Real desk 7.1: a connection's discovery policy, revision and newest scan (`getDiscovery`), shared by key. */
export const DISCOVERY_READ = 'discovery:';
export const discoveryKey = (connectionId: string): string => DISCOVERY_READ + connectionId;
/** The discovery read of `connectionId` (Broker connections form, Opportunities); undefined reads nothing. */
export function useDiscovery(connectionId: string | undefined) {
  return useSharedRead<Discovery>(connectionId ? discoveryKey(connectionId) : undefined, () =>
    api.getDiscovery({ connectionId: connectionId! }),
  );
}
