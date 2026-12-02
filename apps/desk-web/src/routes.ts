/** Route table and hash navigation (reference: docs/design/ennead-reference.html). */
import { closeDialog } from './shell/dialog';

export const APP = 'Ennead AI';

/** Route table of the reference mock (`names`, in rail order: desk first, audit last). */
export const names = {
  desk: 'Desk',
  opportunities: 'Opportunities',
  room: 'Agent Room',
  orders: 'Positions & orders',
  receipts: 'Trade receipts',
  mandates: 'Mandates',
  golive: 'Live access',
  guard: 'Safety controls',
  models: 'Model routing',
  studio: 'Agent Studio',
  strategies: 'Strategy library',
  lab: 'Evaluation lab',
  performance: 'Performance',
  providers: 'Providers & API',
  brokers: 'Broker connections',
  settings: 'Workspace settings',
  audit: 'Activity log',
} as const;

export type RouteKey = keyof typeof names;

/** The three rail groups, exactly as the mock lists them. */
export const groups: readonly (readonly [string, readonly RouteKey[]])[] = [
  ['Trading', ['desk', 'opportunities', 'room', 'orders', 'receipts', 'mandates', 'guard']],
  ['Agents & research', ['models', 'studio', 'strategies', 'lab', 'performance']],
  ['Administration', ['providers', 'brokers', 'golive', 'settings', 'audit']],
];

/** Bottom navigation: [route, short label], then "More". */
export const quick: readonly (readonly [RouteKey, string])[] = [
  ['desk', 'Desk'],
  ['opportunities', 'Ideas'],
  ['room', 'Agents'],
  ['orders', 'Positions'],
];

/** The current route; unknown hashes fall back to the desk. */
export function route(): RouteKey {
  const key = location.hash.slice(1);
  return Object.hasOwn(names, key) ? (key as RouteKey) : 'desk';
}

/**
 * Closes any dialog and navigates. Going to the current route emits `hashchange` so that the shell
 * re-renders (prototype `go`).
 */
export function go(k: RouteKey): void {
  closeDialog();
  if (route() === k) window.dispatchEvent(new HashChangeEvent('hashchange'));
  else location.hash = k;
}
