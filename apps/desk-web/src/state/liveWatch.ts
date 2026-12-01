/**
 * Keeps the live book's lock current (R5-5): live access can expire or be revoked in another tab, so the tab re-reads
 * `me` and `liveAccess` at the authority's expiry (the store also re-reads on every LIVE_DISABLED answer, and the shell
 * polls both while the live book is on screen).
 */
import { useEffect, useRef } from 'react';
import { useStore, type StoreKey } from './store';

/** keys re-read whenever live access may have moved */
export const LIVE_KEYS: StoreKey[] = ['me', 'liveAccess'];
/** setTimeout's ceiling (about 24.8 days); a later expiry is caught by the poll */
const MAX_DELAY = 2 ** 31 - 1;
/** read a little after the expiry so the server has turned it */
const AFTER_MS = 1000;

export function useLiveWatch(): void {
  const store = useStore();
  const expires = store.liveAccess?.authority_expires_at ?? null;
  const refetch = useRef(store.refetch);
  refetch.current = store.refetch;
  useEffect(() => {
    if (!expires) return;
    const delay = Date.parse(expires) - Date.now() + AFTER_MS;
    if (!Number.isFinite(delay) || delay < 0 || delay > MAX_DELAY) return;
    const timer = setTimeout(() => void refetch.current(LIVE_KEYS), delay);
    return () => clearTimeout(timer);
  }, [expires]);
}
