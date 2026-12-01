/**
 * The two books (paper and live) as data. FE-0's `useBook()` (src/theme) reads this hook:
 * `const { env, setEnv, accounts, liveAccess } = useBookData()`.
 *
 * The book is the store's `mode`. Switching it closes every open run stream and dialog and reloads the
 * account-scoped keys; the locked live book is readable (its account has `readable: true`, `enabled: false`).
 * `liveAccess` is tenant-wide: load it with `useLoad(['liveAccess'])` (or `<StoreProvider keys={ENNEAD_KEYS}>`).
 */
import type { LiveAccess, MeAccount } from '../api/types';
import { useStore, type Mode } from './store';

export type Env = Mode;
export type BookAccount = MeAccount;

export interface BookData {
  /** the book on screen */
  env: Env;
  setEnv: (env: Env) => void;
  /** both accounts, as listed by `GET /v1/me` */
  accounts: { paper: BookAccount | undefined; live: BookAccount | undefined };
  /** the account of the book on screen */
  account: BookAccount | undefined;
  /** `GET /v1/live-access`; undefined until loaded */
  liveAccess: LiveAccess | undefined;
  /** server-evaluated `live_ready`: all steps done, unlocked, not revoked or expired, venue supported */
  liveReady: boolean;
  /** why the live book cannot trade (the locked banner text), null when it can */
  blockedReason: string | null;
  /** true while the live book is on screen and cannot trade: nothing may be started or approved */
  locked: boolean;
}

export function useBookData(): BookData {
  const store = useStore();
  const accounts = {
    paper: store.me?.accounts.find((a) => a.environment === 'paper'),
    live: store.me?.accounts.find((a) => a.environment === 'live'),
  };
  const liveAccess = store.liveAccess;
  const liveReady = liveAccess?.live_ready ?? accounts.live?.enabled ?? false;
  return {
    env: store.mode,
    setEnv: store.setMode,
    accounts,
    account: accounts[store.mode],
    liveAccess,
    liveReady,
    blockedReason: liveReady ? null : (liveAccess?.blocked_reason ?? accounts.live?.disabled_reason ?? null),
    locked: store.mode === 'live' && !liveReady,
  };
}
