/**
 * Which store keys each screen shows. The shell reads these (unless fresh) when the screen opens and polls only these
 * (plus the shell's own) while the screen is visible, so nothing is read for a screen that is not on view. Screens
 * may still `useLoad` more; those keys are polled too while they are mounted (`store.watch`).
 */
import type { RouteKey } from '../routes';
import type { StoreKey } from './store';

/** What the chrome shows on every screen: decisions waiting, the clock and crew dots (summary, runs), the books. */
export const SHELL_KEYS: StoreKey[] = ['me', 'prefs', 'summary', 'runs', 'liveAccess'];
/** The chrome keys that move on their own and are polled. `me` and `liveAccess` are polled on the live book only. */
export const SHELL_POLLED: StoreKey[] = ['summary', 'runs'];

export const ROUTE_KEYS: Record<RouteKey, StoreKey[]> = {
  desk: ['candidates', 'mandates', 'orders', 'strategies'],
  opportunities: ['candidates', 'strategies'],
  room: ['orders', 'mandates'],
  orders: ['orders'],
  receipts: ['receipts'],
  mandates: ['mandates', 'orders'],
  golive: ['mandates'],
  guard: ['mandates', 'orders', 'guards'],
  models: ['providers', 'profiles', 'catalog', 'presets', 'routingSummary'],
  studio: ['providers', 'profiles', 'catalog', 'presets', 'routingSummary'],
  strategies: ['strategies'],
  lab: ['evaluations', 'strategies', 'mandates'],
  performance: ['performance'],
  providers: ['providers', 'catalog', 'profiles'],
  brokers: ['connections'],
  settings: ['activity'],
  audit: ['activity'],
};

/**
 * Keys that change only through the person's own writes (which re-read them) or a publish: opening the screen reads
 * them when missing, and the poll leaves them alone.
 */
export const SETTLED_KEYS: StoreKey[] = ['strategies', 'providers', 'profiles', 'catalog', 'presets', 'routingSummary', 'connections', 'prefs'];
