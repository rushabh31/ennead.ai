/** Small hooks over the store for the Ennead screens. */
import { useEffect, useRef } from 'react';
import { apiX, type EquityRange } from '../api/client';
import type { EquityHistoryX } from '../api/types';
import { useSharedRead } from './reads';
import { useStore, type Mode, type StoreKey } from './store';

/**
 * Loads `keys` for the current book when the screen mounts (and again when `env` changes) unless they were read within
 * the freshness window (`FRESH_MS`), and marks them as shown so the shell polls them while the screen is mounted.
 * Returns whether anything is still missing. `maxAgeMs` narrows the freshness window for what a screen must show current.
 */
export function useLoad(keys: StoreKey[], env?: Mode, maxAgeMs?: number): { loading: boolean; errors: Partial<Record<StoreKey, string>> } {
  const store = useStore();
  const target = env ?? store.mode;
  // tolerant of a partial store (component tests inject one)
  const errors = store.errors ?? {};
  const data = (env ? (store.byBook?.[env] ?? store) : store) as unknown as Record<string, unknown>;
  const missing = keys.filter((k) => data[k] === undefined && !errors[k]);
  const signature = target + ':' + keys.join(',');
  const latest = useRef(store);
  latest.current = store;
  const asked = useRef('');
  useEffect(() => {
    const s = latest.current;
    if (!keys.length) return;
    if (s.ensure) void s.ensure(keys, target, maxAgeMs);
    else if (missing.length && asked.current !== signature) {
      asked.current = signature;
      void s.refetch?.(missing, target);
    }
    // only the current book is polled
    return env && env !== s.mode ? undefined : s.watch?.(keys);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [signature]);
  return { loading: missing.length > 0, errors };
}

/**
 * Equity history of the current book for a range, with the deltas measured from `anchor` (the pinned
 * comparison point, default 0 = the first point, so `change`/`change_pct` always come back). The server does all arithmetic: `deltas[i]`, `delta_pcts[i]`.
 * One shared read per account, range and anchor; read again when the account projection moves (at most every
 * `EQUITY_REFRESH_MS`), keeping the last chart meanwhile.
 */
export function useEquityHistory(range: EquityRange, anchor = 0) {
  const { accountId, summary } = useStore();
  const read = useSharedRead<EquityHistoryX>(
    accountId ? `equity:${accountId}:${range}:${anchor}` : undefined,
    () => apiX.getEquityHistory(accountId!, range, anchor),
  );
  useRefreshOnMove(summary?.watermark, read.reload);
  const current = read.data && read.data.range === range ? read.data : undefined;
  return { data: current, error: read.error };
}

/** The account projection moves with every fill and mark: re-read what depends on it, at most this often. */
export const EQUITY_REFRESH_MS = 10_000;

/** Calls `reload` when `stamp` changes after the first render, at most every `EQUITY_REFRESH_MS` (trailing). */
export function useRefreshOnMove(stamp: unknown, reload: () => unknown, every = EQUITY_REFRESH_MS): void {
  const seen = useRef(stamp);
  const last = useRef(0);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const latest = useRef(reload);
  latest.current = reload;
  useEffect(() => {
    if (stamp === undefined || seen.current === stamp) return;
    const first = seen.current === undefined;
    seen.current = stamp;
    if (first) return;
    const wait = Math.max(0, last.current + every - Date.now());
    clearTimeout(timer.current);
    timer.current = setTimeout(() => {
      last.current = Date.now();
      void latest.current();
    }, wait);
  }, [stamp, every]);
  useEffect(() => () => clearTimeout(timer.current), []);
}
