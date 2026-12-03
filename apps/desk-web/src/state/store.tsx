/**
 * Owner: F1. Server data for the whole app. Results are cached per partition: tenant-wide keys by
 * tenant, account keys by tenant + account + environment, so a late response can never show up under
 * the other account.
 */
import { createContext, useCallback, useContext, useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from 'react';
import { copy } from '../copy';
import { api, apiX, isUnauthorized, onAuthChange, onCoolDown, onLiveDisabled, readsCoolUntil, type ApiError, type Schemas } from '../api/client';
import type {
  AccountSummaryX,
  ActivityItemX,
  DeskStatus,
  EquityHistoryX,
  Guards,
  LiveAccess,
  MeX,
  ModelCatalogItem,
  OpportunitiesX,
  OrderJournalX,
  PerformanceX,
  PreferencesX,
  RoutingPreset,
  RoutingSummary,
  StrategyVersionX,
} from '../api/types';
import { closeDialog } from '../shell/dialog';
import { getEnv } from '../theme/book';
import { ATTENTION_READ, FRESH_MS, invalidateReads, isTransient, markWritten } from './reads';
import { closeStreams } from './streams';

export type Mode = 'paper' | 'live';

export type StoreKey =
  | 'me'
  | 'prefs'
  | 'summary'
  | 'mandates'
  | 'runs'
  | 'activity'
  | 'providers'
  | 'profiles'
  | 'connections'
  | 'liveConnections'
  | 'evaluations'
  | 'candidates'
  // Ennead keys: loaded on demand (`useLoad`) or through `ENNEAD_KEYS`
  | 'orders'
  | 'receipts'
  | 'performance'
  | 'equity'
  | 'guards'
  | 'strategies'
  | 'liveAccess'
  | 'catalog'
  | 'presets'
  | 'routingSummary'
  // real desk 6.1: read and polled only while a screen calls `useDeskStatus` (Desk, Agent Room)
  | 'deskStatus';

export interface StoreData {
  me: MeX | undefined;
  prefs: PreferencesX | undefined;
  summary: AccountSummaryX | undefined;
  mandates: Schemas['Mandate'][] | undefined;
  runs: Schemas['Run'][] | undefined;
  activity: ActivityItemX[] | undefined;
  providers: Schemas['Provider'][] | undefined;
  profiles: Schemas['RoleProfile'][] | undefined;
  /** the workspace tiles (`GET /v1/connections`): the same list in both books */
  connections: Schemas['Connection'][] | undefined;
  /** the live account's own connections (`GET /v1/connections?environment=live`) */
  liveConnections: Schemas['Connection'][] | undefined;
  evaluations: Schemas['Evaluation'][] | undefined;
  candidates: OpportunitiesX | undefined;
  /** per book */
  orders: OrderJournalX | undefined;
  receipts: Schemas['ReceiptRow'][] | undefined;
  performance: PerformanceX | undefined;
  /** the default 1M range; other ranges and the pinned anchor: `useEquityHistory` */
  equity: EquityHistoryX | undefined;
  guards: Guards | undefined;
  strategies: StrategyVersionX[] | undefined;
  /** tenant-wide: the live-access state of the live account */
  liveAccess: LiveAccess | undefined;
  catalog: ModelCatalogItem[] | undefined;
  presets: RoutingPreset[] | undefined;
  routingSummary: RoutingSummary | undefined;
  /** per book: `GET /v1/accounts/{id}/desk-status` (codes and counts; sentences in `copy.deskStatus`) */
  deskStatus: DeskStatus | undefined;
}

export interface Store extends StoreData {
  mode: Mode;
  setMode: (mode: Mode) => void;
  /**
   * Reads `keys` now (after a write, or when something is known to have changed). `env` defaults to the current book;
   * reading another book never changes which one is shown.
   */
  refetch: (keys: StoreKey[], env?: Mode) => Promise<void>;
  /**
   * Reads only the keys not read within `maxAgeMs` (default `FRESH_MS`): what a screen that mounts, a navigation and a
   * poll use, so opening a screen again does not read what was read a few seconds ago. Paged lists read their first
   * page and keep the older rows.
   */
  ensure?: (keys: StoreKey[], env?: Mode, maxAgeMs?: number) => Promise<void>;
  /** Marks `keys` as shown by a mounted component (the shell polls only those); returns the release. */
  watch?: (keys: StoreKey[]) => () => void;
  /** The keys mounted components show. */
  watched?: () => StoreKey[];
  /** When each key of the current book was last received (ms since the epoch). */
  receivedAt?: Partial<Record<StoreKey, number>>;
  /** Until when reads are held back by the server's rate limit (0 when they are not). */
  limitedUntil?: number;
  /**
   * The server said these changed (the run's event stream: a fill, an order, an exit, a status change): they are stale
   * from now on, wherever the person is. What is on screen (and the chrome's summary and runs) is re-read at once, one
   * read per key however many events arrive; the rest is read when a screen that shows it opens.
   */
  invalidate?: (keys: StoreKey[], env?: Mode) => Promise<void>;
  /** Keys of the current book invalidated and not read since: their figures are not current. */
  refreshing?: Partial<Record<StoreKey, true>>;
  /** Server message of the last failed read, per key. */
  errors: Partial<Record<StoreKey, string>>;
  /** The readable account of the current mode (the locked live account is readable). */
  accountId: string | undefined;
  /** The same data for each book, so a screen can read the other one (paper proof on the live book). */
  byBook: Record<Mode, StoreData>;
  accountIds: Record<Mode, string | undefined>;
  /** When `summary` was last received (ms since the epoch). */
  summaryAt: number;
  unauthorized: boolean;
}

export const ALL_KEYS: StoreKey[] = [
  'me',
  'prefs',
  'summary',
  'mandates',
  'runs',
  'activity',
  'providers',
  'profiles',
  'connections',
  'evaluations',
  'candidates',
];

/** every key, for the Ennead app (`<StoreProvider keys={ENNEAD_KEYS}>`) */
export const ENNEAD_KEYS: StoreKey[] = [
  ...ALL_KEYS,
  'orders',
  'receipts',
  'performance',
  'equity',
  'guards',
  'strategies',
  'liveAccess',
  'catalog',
  'presets',
  'routingSummary',
  'liveConnections',
];

/** every key a book's slice holds: `ENNEAD_KEYS` (read on start) plus the keys read only on demand */
const SLICE_KEYS: StoreKey[] = [...ENNEAD_KEYS, 'deskStatus'];

/** real desk 6.1: how often a mounted Desk or Agent Room re-reads the desk status */
export const DESK_STATUS_POLL_MS = 5_000;

/**
 * A burst of run events (a trade's fills, orders and exits) re-reads each invalidated key once at once and at most once
 * more at the end of this window, however many events arrive; the staleness mark itself is immediate.
 */
const COALESCE_MS = 2_000;
/** the Desk queue (`getAttention`) follows the run's events at most this often (always once after the last one) */
const ATTENTION_MS = 10_000;

/** keys partitioned by account (tenant + account + environment) */
const ACCOUNT_KEYS: StoreKey[] = ['summary', 'mandates', 'runs', 'candidates', 'orders', 'receipts', 'performance', 'equity', 'guards', 'deskStatus'];
/** keys partitioned by environment only */
const MODE_KEYS: StoreKey[] = ['profiles', 'routingSummary'];

const Context = createContext<Store | null>(null);

const EMPTY: StoreData = {
  me: undefined,
  prefs: undefined,
  summary: undefined,
  mandates: undefined,
  runs: undefined,
  activity: undefined,
  providers: undefined,
  profiles: undefined,
  connections: undefined,
  liveConnections: undefined,
  evaluations: undefined,
  candidates: undefined,
  orders: undefined,
  receipts: undefined,
  performance: undefined,
  equity: undefined,
  guards: undefined,
  strategies: undefined,
  liveAccess: undefined,
  catalog: undefined,
  presets: undefined,
  routingSummary: undefined,
  deskStatus: undefined,
};

async function pages<T>(read: (cursor: string | undefined) => Promise<{ items: T[]; next_cursor?: string | null }>) {
  const items: T[] = [];
  let cursor: string | undefined;
  for (let n = 0; n < 50; n++) {
    const page = await read(cursor);
    items.push(...page.items);
    if (!page.next_cursor) break;
    cursor = page.next_cursor;
  }
  return items;
}

/**
 * The activity list after a poll (R5-7): only the first page is read, and the rows above the newest row already held
 * are put on top. When the page does not reach the held rows (more than a page is new), null asks for a full read.
 */
export function mergeActivity(held: ActivityItemX[], page: ActivityItemX[]): ActivityItemX[] | null {
  if (!held.length) return page;
  const top = JSON.stringify(held[0]);
  const at = page.findIndex((item) => JSON.stringify(item) === top);
  return at < 0 ? null : [...page.slice(0, at), ...held];
}

/** A book is readable when its account is enabled or flagged `readable` (the locked live account). */
const accountOf = (me: MeX | undefined, mode: Mode) =>
  me?.accounts.find((a) => a.environment === mode && (a.enabled || a.readable))?.account_id;

/**
 * The runs list after a light read: the first page replaces the rows it holds and the older rows are kept; when the
 * page does not reach any held row, null asks for a full read.
 */
export function mergeRuns<T extends { run_id: string }>(held: T[], page: T[], complete: boolean): T[] | null {
  if (complete || !held.length) return page;
  const ids = new Set(page.map((r) => r.run_id));
  if (!held.some((r) => ids.has(r.run_id))) return null;
  return [...page, ...held.filter((r) => !ids.has(r.run_id))];
}

function read(key: Exclude<StoreKey, 'me'>, accountId: string, mode: Mode, held?: unknown, light = false): Promise<unknown> {
  switch (key) {
    case 'prefs':
      return apiX.getPreferences();
    case 'summary':
      return apiX.getAccountSummary(accountId);
    case 'mandates':
      return api.listMandates({ accountId }).then((r) => r.items);
    case 'runs': {
      const all = () => pages((cursor) => api.listRuns({ accountId, cursor }));
      if (!light || !Array.isArray(held)) return all();
      // a poll reads the first page only (the newest runs, where statuses move) and keeps the older rows
      return api
        .listRuns({ accountId })
        .then((page) => mergeRuns(held as Schemas['Run'][], page.items, !page.next_cursor) ?? all());
    }
    case 'activity': {
      // the first read takes every page; a refresh reads the first page only and keeps the older rows
      const all = () => pages((cursor) => apiX.listActivity({ cursor }));
      if (!Array.isArray(held)) return all();
      return apiX.listActivity({}).then((page) => mergeActivity(held as ActivityItemX[], page.items) ?? all());
    }
    case 'providers':
      return api.listProviders({}).then((r) => r.items);
    case 'profiles':
      return api.listModelProfiles({ environment: mode }).then((r) => r.items);
    case 'connections':
      // the workspace tiles (the default, paper request): what Broker connections shows in both books
      return api.listConnections({}).then((r) => r.items);
    case 'liveConnections':
      // the live account's own connections (BookEnvironment=live): the live book's Alpaca for Market data
      return api.listConnections({ environment: 'live' }).then((r) => r.items);
    case 'evaluations':
      return api.listEvaluations({}).then((r) => r.items);
    case 'candidates':
      return apiX.getLatestOpportunities(accountId);
    case 'orders':
      return apiX.listOrders(accountId);
    case 'receipts':
      return api.listReceipts({ accountId }).then((r) => r.items);
    case 'performance':
      return apiX.getPerformance(accountId);
    case 'equity':
      // anchor 0: `anchor.change` and `anchor.change_pct` come back against the first point, the default readout
      return apiX.getEquityHistory(accountId, '1M', 0);
    case 'guards':
      return apiX.getAccountGuards(accountId);
    case 'strategies':
      return apiX.listStrategyVersions().then((r) => r.items);
    case 'liveAccess':
      return apiX.getLiveAccess();
    case 'catalog':
      return apiX.listModelCatalog().then((r) => r.items);
    case 'presets':
      return apiX.listModelRoutingPresets(mode).then((r) => r.items);
    case 'routingSummary':
      return apiX.getModelRoutingSummary(mode);
    case 'deskStatus':
      return api.getDeskStatus({ accountId, environment: mode });
  }
}

/** `mark`: the account projection (`summary.watermark`) the entry was read at; a moved account makes it stale */
type Entry = { data?: unknown; error?: string; at: number; transient?: boolean; mark?: number; stale?: boolean };

/** `initial` injects data (component tests); nothing is fetched then. */
export function StoreProvider({
  children,
  initial,
  keys: loadKeys = ALL_KEYS,
}: {
  children: ReactNode;
  initial?: Partial<Store>;
  /** keys read on start and on every book switch (default: the Vector-era set) */
  keys?: StoreKey[];
}) {
  const [mode, setModeState] = useState<Mode>(initial?.mode ?? getEnv());
  const [cache, setCache] = useState<Record<string, Entry>>({});
  const cacheRef = useRef(cache);
  cacheRef.current = cache;
  const unauthorized = useSyncExternalStore(onAuthChange, isUnauthorized);
  const injected = useRef(initial !== undefined).current;

  const modeRef = useRef(mode);
  const latest = useRef<Record<string, number>>({});

  const me = cache['*/me']?.data as MeX | undefined;

  const partition = (key: StoreKey, m: Mode, who: MeX | undefined) => {
    if (key === 'me') return '*/me';
    const tenant = who?.tenant_id ?? who?.user.user_id ?? '';
    if (ACCOUNT_KEYS.includes(key)) return `${tenant}/${accountOf(who, m) ?? '-'}/${m}/${key}`;
    return MODE_KEYS.includes(key) ? `${tenant}/${m}/${key}` : `${tenant}/${key}`;
  };

  /** requests in flight, per slot: concurrent reads of one slot share one request */
  const inflight = useRef<Record<string, Promise<void>>>({});
  /** one forced read queued behind a read in flight, per slot: a burst of invalidations costs one more read */
  const trailing = useRef<Record<string, Promise<void>>>({});
  const watchers = useRef<Map<StoreKey, number>>(new Map());

  const read_ = useCallback(
    async (keys: StoreKey[], env: Mode | undefined, maxAgeMs: number) => {
      if (injected) return;
      const m = env ?? modeRef.current;
      const forced = maxAgeMs <= 0;
      const fresh = (id: string, mark?: number) => {
        const entry = cacheRef.current[id];
        return (
          !forced &&
          !!entry &&
          !entry.stale &&
          entry.data !== undefined &&
          !entry.error &&
          Date.now() - entry.at < maxAgeMs &&
          (mark === undefined || entry.mark === mark)
        );
      };
      const load = (id: string, request: () => Promise<unknown>, markOf?: () => number | undefined): Promise<void> => {
        const running = inflight.current[id];
        // a read started before a write must not stand in for the read the write asked for
        if (running && !forced) return running;
        if (running)
          return (trailing.current[id] ??= running.then(() => {
            delete trailing.current[id];
            return load(id, request, markOf);
          }));
        const turn = (latest.current[id] = (latest.current[id] ?? 0) + 1);
        const box: { done?: Promise<void> } = {};
        const done = (box.done = (async () => {
          await Promise.resolve();
          try {
            const mark = markOf?.();
            const data = await request();
            if (latest.current[id] === turn) {
              const entry = { data, at: Date.now(), mark };
              cacheRef.current = { ...cacheRef.current, [id]: entry };
              setCache((c) => ({ ...c, [id]: entry }));
            }
          } catch (error) {
            if (latest.current[id] === turn) {
              const message = (error as ApiError).message;
              const transient = isTransient(error);
              const held = cacheRef.current[id];
              const entry = { data: held?.data, at: held?.at ?? 0, error: message, transient, stale: held?.stale, mark: held?.mark };
              cacheRef.current = { ...cacheRef.current, [id]: entry };
              setCache((c) => ({ ...c, [id]: entry }));
            }
          } finally {
            if (inflight.current[id] === box.done) delete inflight.current[id];
          }
        })());
        inflight.current[id] = done;
        return done;
      };
      // `me` is read through the same slot as every key: concurrent reads share one request. Who the reads are for
      // is the `me` actually held (FIX4-RATE): never a promise another caller may have dropped after a failure
      const heldMe = () => cacheRef.current['*/me'];
      if ((keys.includes('me') && !fresh('*/me')) || heldMe()?.data === undefined)
        await load('*/me', () => api.getMe({}));
      const meEntry = heldMe();
      const who = meEntry?.data as MeX | undefined;
      if (!who) {
        // nothing to read the keys for: say why wherever data is missing; the shell retries (App.tsx RETRY_MS, and
        // at the end of a 429's Retry-After)
        const message = meEntry?.error ?? copy.common.requestFailed;
        setCache((c) => ({ ...c, '*/error': { error: message, at: 0, transient: meEntry?.transient ?? true } }));
        return;
      }
      setCache((c) => {
        if (!c['*/error']) return c;
        const { ['*/error']: _, ...rest } = c;
        return rest;
      });
      const accountId = accountOf(who, m);
      // what the account keys were read against: a fill or a close moves the watermark and ends their freshness
      const summarySlot = partition('summary', m, who);
      const watermark = () => (cacheRef.current[summarySlot]?.data as AccountSummaryX | undefined)?.watermark;
      await Promise.all(
        keys
          .filter((k): k is Exclude<StoreKey, 'me'> => k !== 'me')
          .filter((k) => accountId !== undefined || !ACCOUNT_KEYS.includes(k))
          .map((k) => {
            const slot = partition(k, m, who);
            const tracked = ACCOUNT_KEYS.includes(k) && k !== 'summary';
            if (fresh(slot, tracked ? watermark() : undefined)) return undefined;
            return load(slot, () => read(k, accountId ?? '', m, cacheRef.current[slot]?.data, !forced), tracked ? watermark : undefined);
          }),
      );
    },
    [injected],
  );

  const refetch = useCallback(
    (keys: StoreKey[], env?: Mode) => {
      markWritten();
      return read_(keys, env, 0);
    },
    [read_],
  );
  const ensure = useCallback((keys: StoreKey[], env?: Mode, maxAgeMs = FRESH_MS) => read_(keys, env, maxAgeMs), [read_]);
  const watch = useCallback((keys: StoreKey[]) => {
    for (const k of keys) watchers.current.set(k, (watchers.current.get(k) ?? 0) + 1);
    return () => {
      for (const k of keys) {
        const n = (watchers.current.get(k) ?? 1) - 1;
        if (n > 0) watchers.current.set(k, n);
        else watchers.current.delete(k);
      }
    };
  }, []);
  const watched = useCallback(() => [...watchers.current.keys()], []);

  const flushTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const attentionTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  /** per slot: when an invalidation last re-read it, and the trailing re-read waiting for the end of its window */
  const coalescedAt = useRef<Record<string, number>>({});
  const trailingRead = useRef<Record<string, ReturnType<typeof setTimeout>>>({});
  const attentionAt = useRef(0);
  const flushKeys = useRef<Map<Mode, Set<StoreKey>>>(new Map());
  const invalidate = useCallback(
    (keys: StoreKey[], env?: Mode) => {
      if (injected) return Promise.resolve();
      const m = env ?? modeRef.current;
      const who = cacheRef.current['*/me']?.data as MeX | undefined;
      const marked: Record<string, Entry> = {};
      for (const k of keys) {
        const id = partition(k, m, who);
        const entry = cacheRef.current[id];
        if (entry) marked[id] = { ...entry, stale: true };
      }
      cacheRef.current = { ...cacheRef.current, ...marked };
      setCache((c) => {
        const next = { ...c };
        for (const id of Object.keys(marked)) if (next[id]) next[id] = { ...next[id]!, stale: true };
        return next;
      });
      const set = flushKeys.current.get(m) ?? new Set<StoreKey>();
      keys.forEach((k) => set.add(k));
      flushKeys.current.set(m, set);
      // one flush for a burst of events (several events in one stream message, a fill and its status change)
      flushTimer.current ??= setTimeout(() => {
        flushTimer.current = undefined;
        // what needs the person (the Desk queue, Ask) moves with the same events: re-read at most every ATTENTION_MS,
        // always once after the last event (trailing); the equity chart follows the watermark (hooks.ts useRefreshOnMove)
        if (!attentionTimer.current)
          attentionTimer.current = setTimeout(
            () => {
              attentionTimer.current = undefined;
              attentionAt.current = Date.now();
              invalidateReads(ATTENTION_READ);
            },
            Math.max(0, attentionAt.current + ATTENTION_MS - Date.now()),
          );
        const pending = flushKeys.current;
        flushKeys.current = new Map();
        const shown = new Set<StoreKey>([...watchers.current.keys(), 'summary', 'runs']);
        for (const [book, set] of pending) {
          if (book !== modeRef.current) continue;
          // per key: the first invalidation re-reads at once (leading edge), later ones within COALESCE_MS merge into
          // one read at the end of the window (trailing); a read in flight gets at most one follow-up (read_ / load)
          const who = cacheRef.current['*/me']?.data as MeX | undefined;
          const now: StoreKey[] = [];
          for (const k of [...set].filter((key) => shown.has(key))) {
            const id = partition(k, book, who);
            if (trailingRead.current[id]) continue;
            const wait = (coalescedAt.current[id] ?? -Infinity) + COALESCE_MS - Date.now();
            if (wait <= 0) {
              coalescedAt.current[id] = Date.now();
              now.push(k);
            } else
              trailingRead.current[id] = setTimeout(() => {
                delete trailingRead.current[id];
                coalescedAt.current[id] = Date.now();
                if (book === modeRef.current) void read_([k], book, 0);
              }, wait);
          }
          if (now.length) void read_(now, book, 0);
        }
      }, 0);
      return Promise.resolve();
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [injected, read_],
  );
  useEffect(
    () => () => {
      clearTimeout(flushTimer.current);
      clearTimeout(attentionTimer.current);
      Object.values(trailingRead.current).forEach(clearTimeout);
    },
    [],
  );
  const limitedUntil = useSyncExternalStore(onCoolDown, () => (readsCoolUntil() > Date.now() ? readsCoolUntil() : 0));

  const setMode = useCallback(
    (next: Mode) => {
      closeStreams();
      closeDialog();
      modeRef.current = next;
      setModeState(next);
      void ensure(loadKeys, next);
    },
    [ensure, loadKeys],
  );

  useEffect(() => {
    // StrictMode mounts twice: the second start finds the first one's reads in flight or fresh
    void ensure(loadKeys);
    // the keys of a provider are fixed for its lifetime
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ensure]);

  // a LIVE_DISABLED answer anywhere means live access moved (expired, revoked, re-locked): re-read it (R5-5)
  useEffect(() => onLiveDisabled(() => void refetch(['me', 'liveAccess'])), [refetch]);

  const slice = (m: Mode): StoreData => {
    const out: StoreData = { ...EMPTY };
    for (const key of SLICE_KEYS) (out as unknown as Record<string, unknown>)[key] = cache[partition(key, m, me)]?.data;
    return out;
  };
  const data = slice(mode);
  const errors: Partial<Record<StoreKey, string>> = {};
  const receivedAt: Partial<Record<StoreKey, number>> = {};
  const refreshing: Partial<Record<StoreKey, true>> = {};
  for (const key of SLICE_KEYS) {
    const entry = cache[partition(key, mode, me)];
    if (entry?.at) receivedAt[key] = entry.at;
    if (entry?.stale) refreshing[key] = true;
    // a failed `me` read leaves every key without its account: say so wherever data is missing
    const error = entry?.error ?? (loadKeys.includes(key) || entry?.data === undefined ? cache['*/error']?.error : undefined);
    if (error) errors[key] = error;
  }

  const store: Store = {
    ...data,
    errors,
    accountId: accountOf(initial?.me ?? me, mode),
    accountIds: { paper: accountOf(initial?.me ?? me, 'paper'), live: accountOf(initial?.me ?? me, 'live') },
    byBook: { paper: slice('paper'), live: slice('live') },
    summaryAt: cache[partition('summary', mode, me)]?.at ?? 0,
    unauthorized,
    receivedAt,
    limitedUntil,
    refreshing,
    ...initial,
    refetch: initial?.refetch ?? refetch,
    ensure: initial?.ensure ?? (initial?.refetch ? (keys, env) => initial.refetch!(keys, env) : ensure),
    watch: initial?.watch ?? watch,
    watched: initial?.watched ?? watched,
    invalidate: initial?.invalidate ?? (initial?.refetch ? (keys, env) => initial.refetch!(keys, env) : invalidate),
    mode,
    setMode,
  };
  return <Context.Provider value={store}>{children}</Context.Provider>;
}

export function useStore(): Store {
  const store = useContext(Context);
  if (!store) throw new Error('useStore requires StoreProvider');
  return store;
}

/**
 * Real desk 6.1: the desk status of the current book, read on mount and every `DESK_STATUS_POLL_MS` while the calling
 * screen is mounted and the page visible, through the store's freshness gate (`ensure`); marked as shown so a failed
 * read is retried by the shell. Call it from the Desk and the Agent Room only.
 */
export function useDeskStatus(): DeskStatus | undefined {
  const store = useStore();
  const latest = useRef(store);
  latest.current = store;
  const mode = store.mode;
  useEffect(() => {
    const s = latest.current;
    const release = s.watch?.(['deskStatus']);
    const tick = () => {
      if (document.visibilityState !== 'hidden') void latest.current.ensure?.(['deskStatus'], undefined, DESK_STATUS_POLL_MS - 500);
    };
    tick();
    const timer = setInterval(tick, DESK_STATUS_POLL_MS);
    return () => {
      clearInterval(timer);
      release?.();
    };
  }, [mode]);
  return store.deskStatus;
}
