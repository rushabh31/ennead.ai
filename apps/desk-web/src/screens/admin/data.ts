/**
 * Data access of the admin slice (live access, guards, order journal, activity export). Everything the
 * screens read or write goes through here, so a change of the data layer touches this file. These reads are
 * slice-local (not store keys) so the screens do not depend on which keys the store carries.
 */
import { useCallback, useMemo, useRef } from 'react';
import { api, apiX, type Schemas } from '../../api/client';
import type { AccountGuards, GuardKey, LiveAccess, LiveAccessStep } from '../../api/types';
import { toast } from '../../shell/toast';
import { useLoad } from '../../state/hooks';
import { useStore, type Store } from '../../state/store';

export type { AccountGuards, GuardKey, LiveAccess };
export { LIVE_LOCKED_GUARDS } from '../../api/types';
export type OrderJournal = Schemas['OrderJournal'];
export type FlattenPlan = Schemas['FlattenPlan'];

export const AUTO = 'Automatic execution';
export const AUTHORITY_LABEL = { review: 'Review every proposal', auto: AUTO } as const;
export const EXPIRY_LABEL = { session: 'At the end of this session', '7d': 'In 7 days', '30d': 'In 30 days' } as const;
export type Authority = keyof typeof AUTHORITY_LABEL;
export type Expiry = keyof typeof EXPIRY_LABEL;
export const authorityCode = (label: string): Authority => (label === AUTO ? 'auto' : 'review');
export const expiryCode = (label: string): Expiry =>
  (Object.keys(EXPIRY_LABEL) as Expiry[]).find((k) => EXPIRY_LABEL[k] === label) ?? 'session';

const DASH = '';
export interface LiveSteps {
  broker: { done: boolean; summary: string | null; broker: 'Alpaca' | 'Robinhood MCP' | null; alias: string; ref: string };
  proof: { done: boolean; closed_trades: number; net: string };
  limits: { done: boolean; capital: string; planned_loss: string; stress_limit: string; daily_loss: string };
  authority: { done: boolean; authority: Authority | null; expiry_choice: Expiry | null };
  unlock: { done: boolean };
}

/** The server's flat step list as one object per step; absent members get neutral defaults. */
export function stepsOf(access: LiveAccess): LiveSteps {
  const by = (key: LiveAccessStep['key']): LiveAccessStep => access.steps.find((s) => s.key === key) ?? { key, done: false };
  const b = by('broker'), p = by('paper_proof'), l = by('limits'), a = by('authority'), u = by('unlock');
  return {
    broker: { done: b.done, summary: b.summary ?? null, broker: b.broker ?? null, alias: b.alias ?? DASH, ref: b.ref ?? DASH },
    proof: { done: p.done, closed_trades: p.closed_trades ?? 0, net: p.net ?? '0.00' },
    limits: {
      done: l.done,
      capital: l.capital ?? '',
      planned_loss: l.planned_loss ?? '',
      stress_limit: l.stress_limit ?? '',
      daily_loss: l.daily_loss ?? '',
    },
    authority: { done: a.done, authority: a.authority ?? null, expiry_choice: a.expiry_choice ?? null },
    unlock: { done: u.done },
  };
}

/**
 * A read of one store key through the shared store cache (R5-7): sibling components and the other screens that show
 * the same resource share one read and one freshness window, and a failed read keeps the last good data. `reload`
 * reads it again now (after a write).
 */
function useStoreRead<K extends 'liveAccess' | 'guards' | 'orders'>(key: K, enabled = true, maxAgeMs?: number) {
  const store = useStore();
  const keys = useMemo(() => (enabled ? [key] : []), [key, enabled]);
  useLoad(keys, undefined, maxAgeMs);
  const refetch = useRef(store.refetch);
  refetch.current = store.refetch;
  const reload = useCallback(() => void refetch.current([key]), [key]);
  if (!enabled) return { data: undefined, error: undefined, reload };
  // invalidated by the event stream and not read since: not shown as current (see book/data.ts)
  return { data: (store.refreshing?.[key] ? undefined : store[key]) as Store[K], error: store.errors?.[key], reload };
}

/**
 * `GET /v1/live-access`: the live-access state of the tenant's live account. The screens that act on it (Live access,
 * Safety controls) read it when they open: it can change elsewhere (an expiry, a revoke in another tab).
 */
export const useLiveAccess = () => useStoreRead('liveAccess', true, LIVE_OPEN_MS);
/** opening Live access or Safety controls always reads live access (concurrent mounts still share one read) */
const LIVE_OPEN_MS = 1;

/** The automatic guards of the account on screen (`accountId` is the store's account of the current book). */
export const useGuards = (accountId: string | undefined) => useStoreRead('guards', !!accountId);

/** The order journal of the account on screen (paused flag, working and held orders). */
export const useJournal = (accountId: string | undefined) => useStoreRead('orders', !!accountId);

/** Runs a write; a failure shows the server's message as a toast. Resolves to whether it succeeded. */
export async function attempt(write: () => Promise<unknown>): Promise<boolean> {
  try {
    await write();
    return true;
  } catch (error) {
    toast((error as Error).message);
    return false;
  }
}

/** A live-access write plus the re-reads it causes (the locked banner, the live mandate, the log). */
export async function saveLive(store: Pick<Store, 'refetch'>, reload: () => void, write: () => Promise<unknown>) {
  const ok = await attempt(write);
  reload();
  // a refusal can mean the live state moved under us (expired, revoked): re-read it either way
  // step 1 writes the live account's own Alpaca connection (GET /v1/connections?environment=live)
  await Promise.all([store.refetch(['me', 'liveAccess', 'activity', 'liveConnections']), store.refetch(['mandates'], 'live')]);
  return ok;
}

export const liveApi = {
  broker: apiX.putLiveAccessBroker,
  limits: apiX.putLiveAccessLimits,
  authority: apiX.putLiveAccessAuthority,
  /** `confirm` is what the user typed (the server checks it is exactly GO LIVE) */
  unlock: (confirm: string) => apiX.unlockLiveAccess(confirm as 'GO LIVE'),
  revoke: (reason: string) => apiX.revokeLiveAccess(reason),
};

export const guardApi = {
  put: (accountId: string, body: AccountGuards) => apiX.putAccountGuards(accountId, body),
  pause: (accountId: string, reason: string) => api.pauseAccount({ accountId }, { reason }),
  resume: (accountId: string, reason: string) => api.resumeAccount({ accountId }, { reason }),
  cancelWorking: (accountId: string) => apiX.cancelWorkingOrders(accountId, 'Cancelled from Safety controls'),
};

export const getHealth = () => api.getHealth({});

/**
 * The health report's `live` block (live-readiness design, "Frozen interfaces"). The generated schema does not carry it
 * yet: S4 must expose it on `GET /v1/admin/health-report` as `live`. Absent (an older server) means no live notice.
 */
export interface LiveHealth {
  operator_enabled: boolean;
  mode: 'full' | 'exits_only' | 'off';
  live_ready: boolean;
  blocked_reason: string | null;
  authority_expires_at: string | null;
  revoked_at: string | null;
  /** absent = unknown: the shell shows no banner for it */
  worker_healthy?: boolean;
  worker_lease_expires_at?: string | null;
  venue_break?: { kind: string; opened_at: string; detail: string } | null;
  live_exposure?: string;
  build?: 'release' | 'testkit';
}
export type HealthReportLive = Awaited<ReturnType<typeof api.getHealthReport>> & { live?: LiveHealth; egress?: { live?: string } };
export const getHealthReport = () => api.getHealthReport({}) as Promise<HealthReportLive>;
export { useStore };
