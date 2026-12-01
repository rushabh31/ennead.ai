/**
 * Writes that touch several store keys. Money never passes through here as a number.
 * Each action performs the request, then refetches what the server changed.
 */
import { api, apiX, withGestureKey } from '../api/client';
import type { Theme } from '../api/types';
import { useStore, type Mode } from './store';

/** The reasons the desk records with a pause or resume of a whole book from the Mandates screen. */
export const PAUSE_REASON = 'Paused all new entries from the desk';
export const RESUME_REASON = 'Resumed entries from the desk';

export function useActions() {
  const store = useStore();
  /** the loaded preferences; when their read failed, read them now (a save sends the full body) */
  const prefs = async () => store.prefs ?? (await apiX.getPreferences());
  const savePrefs = async (patch: Partial<NonNullable<typeof store.prefs>>) => {
    await apiX.putPreferences({ ...(await prefs()), ...patch });
    await store.refetch(['prefs', 'activity']);
  };
  return {
    /** the theme is a workspace preference, so it follows the user to another browser */
    setTheme: (theme: Theme) => savePrefs({ theme }),
    savePrefs,
    toggleWatch: async (symbol: string) => {
      const list = (await prefs()).watchlist ?? [];
      return savePrefs({ watchlist: list.includes(symbol) ? list.filter((s) => s !== symbol) : [...list, symbol] });
    },
    /**
     * Pause or resume all new entries of a book (account level). The server requires `{reason}`. Each call is one user
     * gesture with its own idempotency key, so a later click never replays the stored result of an earlier one; a retry
     * after a 429 or an unknown outcome is the same gesture and reuses it (`withGestureKey`).
     */
    async setEntriesPaused(paused: boolean, env: Mode = store.mode, reason = paused ? PAUSE_REASON : RESUME_REASON) {
      const accountId = store.accountIds[env];
      if (!accountId) return;
      await withGestureKey(`${paused ? 'pause' : 'resume'}:${accountId}`, (idempotencyKey) =>
        paused
          ? api.pauseAccount({ accountId }, { reason }, { idempotencyKey })
          : api.resumeAccount({ accountId }, { reason }, { idempotencyKey }),
      );
      await store.refetch(['orders', 'mandates', 'activity'], env);
    },
    async cancelWorking(env: Mode = store.mode) {
      const accountId = store.accountIds[env];
      if (!accountId) return;
      await withGestureKey(`cancel-working:${accountId}`, (idempotencyKey) =>
        apiX.cancelWorkingOrders(accountId, undefined, { idempotencyKey }),
      );
      await store.refetch(['orders', 'runs', 'summary', 'activity'], env);
    },
    /** Live access writes re-read every key they change (the locked banner, the live account). */
    async refreshLive() {
      await store.refetch(['me', 'liveAccess', 'activity']);
    },
  };
}
