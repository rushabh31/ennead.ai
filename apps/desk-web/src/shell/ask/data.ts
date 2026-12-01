/**
 * Ask the desk: what an answer reads, and the one place the cross-slice seams are wired.
 *
 * `loadAskData(intent, deps)` reads only what the intent needs (E §6), through `deps`, so the answer tests can pass
 * fixtures and spies. `useAskDeps()` builds the real `deps` from the store, the API client and the other slices'
 * modules: C's plan grid, draft and resolver (`room/negotiation.ts`), B's queue titles (`screens/desk/queue.ts`) and
 * D's source suffix (`room/views` `cardSuffix`). A missing value reads as a failed read, never as an invented one.
 *
 * Money stays a Decimal string end to end: nothing here parses, adds or rounds an amount.
 */
import { useRef } from 'react';
import { api, apiX, type Schemas } from '../../api/client';
import { copy } from '../../copy';
import { applyPlanEdit, negotiationOf, primePlanOptions, resolveGridPrice, type GridResolution } from '../../room/negotiation';
import { compareDecimal, isDecimalString } from '../../room/ticks';
import { selectRunId, useUi } from '../../room/uiState';
import { cardSuffix } from '../../room/views';
import { deskQueueTitles, toDeskItems } from '../../screens/desk/queue';
import { useStore, type Mode } from '../../state/store';
import type { Intent } from './router';

export type PlanOptions = Schemas['PlanOptions'];
export type PlanPoint = Schemas['PlanPoint'];
export type RunEvidence = Schemas['RunEvidence'];
export type EvidenceCard = Schemas['EvidenceCard'];
export type Attention = Schemas['Attention'];
export type RiskNow = Schemas['RiskNow'];
export type RoomDissent = Schemas['RoomDissent'];
export type ProposalExtras = Schemas['ProposalExtras'];
export type Candidate = Schemas['Candidate'];
type Snapshot = Schemas['RunSnapshot'] & {
  dissents?: RoomDissent[];
  proposal_extras?: ProposalExtras;
  risk_now?: RiskNow | null;
};

export type { GridResolution };

export type ApplyResult = { ok: true; point?: PlanPoint } | { ok: false; reason: string; resolution?: GridResolution | null };

/** The run Ask answers about (mock `currentRun()`). */
export interface AskRun {
  run_id: string;
  display_id: string;
  status: string;
  symbol: string;
  run_source: 'fixture' | 'market';
}

export interface AskData {
  env: Mode;
  run: AskRun | null;
  /** the run's decision waits for the person (C's `isAwaitingDecision`: `Decision.status === pending_approval`) */
  pending: boolean;
  /** a read failed: the answer is this common error text, with no actions */
  error?: string;
  plan?: {
    options: PlanOptions;
    /** the person's draft point when one exists, else the crew's */
    current: PlanPoint;
    /** C's resolution of the typed price; null when there is nothing to resolve (no second target, not a decimal) */
    resolution: GridResolution | null;
  };
  candidate?: Candidate;
  evidence?: RunEvidence;
  /** D's source line per card, in card order */
  sourceLines?: string[];
  risk?: {
    risk_now: RiskNow | null;
    point: PlanPoint | null;
    cash_reservation: string | null;
    entryWorking: boolean;
  };
  needs?: string[];
  cost?: { settled: string; roles: { role: number; cost: string }[]; est_cost_per_run: string | null };
  dissents?: RoomDissent[];
  extras?: ProposalExtras | null;
  pnl?: { equity: string; closed_trades: number; net: string; held_qty: number };
  held_qty?: number;
}

export interface AskDeps {
  env: Mode;
  accountId: string | undefined;
  run: AskRun | null;
  snapshot(runId: string): Promise<Snapshot>;
  planOptions(decisionId: string): Promise<PlanOptions>;
  /** C's draft point for this decision, or null */
  draft(options: PlanOptions): PlanPoint | null;
  /** C's `resolveGridPrice`: the other axis is held at the person's draft (or the crew's) */
  resolveGridPrice(options: PlanOptions, kind: 'stop' | 't2', price: string): GridResolution | null;
  evidence(runId: string, bar?: number): Promise<RunEvidence>;
  /** the Ask news line's source: `{source_label} · {suffix}` (D's `cardSuffix`, rulings §18 over §2) */
  sourceLine(card: EvidenceCard, runSource: RunEvidence['run_source']): string;
  attention(accountId: string): Promise<Attention>;
  /** B's `toDeskItems` then `deskQueueTitles` */
  deskTitles(att: Attention, env: Mode): string[];
  candidates(): Promise<Candidate[]>;
  orders(accountId: string): Promise<Schemas['OrderJournal']>;
  summary(accountId: string): Promise<Schemas['AccountSummary']>;
  routingSummary(): Promise<Schemas['ModelRoutingSummary']>;
}

/* ---------- pure helpers ---------- */

const WORKING = new Set(['risk_accepted', 'ready', 'submitting', 'acknowledged', 'partially_filled', 'cancel_pending', 'replace_pending', 'submission_unknown']);

/** the run's entry order is working and nothing is held (desk: "the entry order is working") */
export function entryWorking(orders: Schemas['OrderJournal'] | undefined, runId: string): boolean {
  const item = orders?.items.find((i) => i.run_id === runId);
  if (!item || item.shares_held > 0) return false;
  return item.orders.some((o) => o.kind === 'entry' && o.leaves_qty > 0 && WORKING.has(o.state));
}

/** the three costliest roles: Decimal-string compare, ties to the lower role index, no arithmetic */
export function topRoleCosts(states: readonly Schemas['RoleState'][]): { role: number; cost: string }[] {
  return states
    .filter((s): s is Schemas['RoleState'] & { cost: string } => typeof s.cost === 'string' && isDecimalString(s.cost))
    .map((s) => ({ role: s.index, cost: s.cost }))
    .sort((a, b) => compareDecimal(b.cost, a.cost) || a.role - b.role)
    .slice(0, 3);
}

/* ---------- rate limits ---------- */

/** how many times a read refused with 429 is sent again, once its Retry-After (plus jitter) has passed */
export const ASK_RETRIES_429 = 2;
const DEFAULT_RETRY_MS = 1_000;
const JITTER_MS = 250;
const wait = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));

/**
 * Sends a read again after a 429, like the shared reads layer (`state/reads.ts`): wait out the server's Retry-After plus
 * a little jitter, at most `ASK_RETRIES_429` times. Only reads come through here; Ask never writes.
 */
export async function retry429<T>(read: () => Promise<T>, retries = ASK_RETRIES_429): Promise<T> {
  for (let attempt = 0; ; attempt++) {
    try {
      return await read();
    } catch (e) {
      const err = e as { status?: number; retryAfterMs?: number };
      if (err?.status !== 429 || attempt >= retries) throw e;
      await wait((err.retryAfterMs ?? DEFAULT_RETRY_MS) + Math.random() * JITTER_MS);
    }
  }
}

const READS = ['snapshot', 'planOptions', 'evidence', 'attention', 'candidates', 'orders', 'summary', 'routingSummary'] as const;

const wrapped = new WeakSet<AskDeps>();

/** The same deps with every server read wrapped in `retry429` (wrapping twice is a no-op). */
export function retrying(deps: AskDeps): AskDeps {
  if (wrapped.has(deps)) return deps;
  const out = { ...deps } as AskDeps;
  wrapped.add(out);
  for (const k of READS) {
    const f = deps[k] as ((...a: unknown[]) => Promise<unknown>) | undefined;
    if (typeof f === 'function') (out as unknown as Record<string, unknown>)[k] = (...a: unknown[]) => retry429(() => f(...a));
  }
  return out;
}

const errorText = (e: unknown): string => (e instanceof Error && e.message ? e.message : copy.common.requestFailed);

/* ---------- the loader ---------- */

/** Reads what `intent` needs. Never throws: a failed read becomes `error` (deviation `shell-ask-read-failed`). */
export async function loadAskData(intent: Intent, given: AskDeps): Promise<AskData> {
  const deps = retrying(given);
  const base: AskData = { env: deps.env, run: deps.run, pending: false };
  const kind = intent.kind;
  if (kind === 'screens' || kind === 'help' || kind === 'pause') return base;
  try {
    // every other intent reads the current run's snapshot (status, decision, position, spend, dissents, extras)
    const snap = deps.run ? await deps.snapshot(deps.run.run_id) : null;
    // the snapshot is the fresher source of the run's symbol and status
    const run =
      deps.run && snap ? { ...deps.run, symbol: snap.instrument?.symbol || deps.run.symbol, status: snap.run?.status ?? deps.run.status } : deps.run;
    const decision = snap?.decision ?? null;
    const pending = decision?.status === 'pending_approval';
    const data: AskData = { ...base, run, pending };
    const held = snap?.position?.held_qty ?? snap?.run?.shares_held ?? 0;
    switch (kind) {
      case 'planEdit': {
        if (!decision || !pending) return data;
        const options = await deps.planOptions(decision.decision_id);
        const current = deps.draft(options) ?? options.crew;
        const planKind = intent.planKind ?? 'stop';
        const resolution =
          planKind === 't2' && options.bounds.target2 === null ? null : deps.resolveGridPrice(options, planKind, intent.price ?? '');
        return { ...data, plan: { options, current, resolution } };
      }
      case 'skip': {
        const list = await deps.candidates();
        return { ...data, candidate: list.find((c) => c.sym === intent.sym) };
      }
      case 'news': {
        if (!run) return data;
        const evidence = await deps.evidence(run.run_id, snap?.clock.bar);
        return { ...data, evidence, sourceLines: evidence.cards.map((c) => deps.sourceLine(c, evidence.run_source)) };
      }
      case 'worst': {
        const risk_now = snap?.risk_now ?? null;
        // shares held but no worst case from the server: never say "no shares are held"
        if (!risk_now && held > 0) return { ...data, error: copy.common.requestFailed };
        let point: PlanPoint | null = null;
        if (!risk_now && pending && decision) {
          const options = await deps.planOptions(decision.decision_id);
          point = deps.draft(options) ?? options.crew;
        }
        const orders = !risk_now && !pending && run && deps.accountId ? await deps.orders(deps.accountId) : undefined;
        return {
          ...data,
          risk: {
            risk_now,
            point,
            cash_reservation: decision?.review.cash_reservation ?? null,
            entryWorking: run ? entryWorking(orders, run.run_id) : false,
          },
        };
      }
      case 'needs': {
        if (!deps.accountId) return { ...data, error: copy.common.requestFailed };
        return { ...data, needs: deps.deskTitles(await deps.attention(deps.accountId), deps.env) };
      }
      case 'cost': {
        if (!snap) return data;
        const routing = await deps.routingSummary().catch(() => null);
        return {
          ...data,
          cost: { settled: snap.spend.settled, roles: topRoleCosts(snap.role_states), est_cost_per_run: routing?.est_cost_per_run ?? null },
        };
      }
      case 'challenger': {
        const bar = snap?.clock.bar ?? Infinity;
        return { ...data, dissents: (snap?.dissents ?? []).filter((d) => d.bar <= bar) };
      }
      case 'strategy':
        return { ...data, extras: snap?.proposal_extras ?? null };
      case 'pnl': {
        if (!deps.accountId) return { ...data, error: copy.common.requestFailed };
        const s = await deps.summary(deps.accountId);
        return { ...data, pnl: { equity: s.equity, closed_trades: s.closed_trades, net: s.net_trade_contribution, held_qty: held } };
      }
      case 'flatten':
      case 'refuse':
        return { ...data, held_qty: held };
    }
  } catch (e) {
    return { ...base, error: errorText(e) };
  }
}

/* ---------- wiring: the real deps (the only place the other slices are imported) ---------- */

/**
 * The Ask news line's source: the server's source name, then D's suffix. A fixture run reads `synthetic feed` on every
 * card (rulings §18); a Market run maps the card's `verification` through the closed map (rulings §2).
 */
export const askSourceLine = (card: Pick<EvidenceCard, 'source_label' | 'verification'>, runSource?: RunEvidence['run_source'] | null): string =>
  card.source_label + ' · ' + cardSuffix(card.verification, runSource);

/** the point of C's draft for a run, or null when the person has not changed the plan */
function draftOf(runId: string | undefined, options: PlanOptions): PlanPoint | null {
  if (!runId) return null;
  const neg = negotiationOf(runId);
  return neg.draft && neg.options?.decision_id === options.decision_id ? neg.point : null;
}

/** C's `applyPlanEdit`: sets the client draft only (sessionStorage), never a network write */
export function applyPlanEditSeam(runId: string, kind: 'stop' | 't2', price: string): ApplyResult {
  return applyPlanEdit(runId, kind, price);
}

const toAskRun = (r: Schemas['Run'], symbol?: string): AskRun => ({
  run_id: r.run_id,
  display_id: r.display_id,
  status: r.status,
  symbol: symbol ?? r.market_symbol ?? '',
  run_source: r.run_source ?? (r.fixture ? 'fixture' : 'market'),
});

/** The real deps, rebuilt per render; read through the returned ref inside async work. */
export function useAskDeps(): { current: AskDeps } {
  const store = useStore();
  const ui = useUi();
  const env = store.mode;
  const runId = selectRunId(store.runs, ui);
  const runRow = store.runs?.find((r) => r.run_id === runId);
  const symbols = useRef(new Map<string, string>());
  const ref = useRef<AskDeps>(null as unknown as AskDeps);
  const run = runRow ? toAskRun(runRow, symbols.current.get(runRow.run_id)) : null;
  ref.current = {
    env,
    accountId: store.accountId,
    run,
    snapshot: async (id) => {
      const s = (await apiX.getRunSnapshot(id, env)) as Snapshot;
      symbols.current.set(id, s.instrument.symbol);
      if (ref.current.run && ref.current.run.run_id === id) ref.current.run = { ...ref.current.run, symbol: s.instrument.symbol, status: s.run.status };
      return s;
    },
    planOptions: async (decisionId) => {
      const options = (await api.getPlanOptions({ decisionId })) as PlanOptions;
      // shared with the Room and the Desk, so an Apply finds the grid it was answered from
      const id = ref.current.run?.run_id;
      if (id) primePlanOptions(id, options);
      return options;
    },
    draft: (options) => draftOf(ref.current.run?.run_id, options),
    resolveGridPrice: (options, kind, price) => {
      const id = ref.current.run?.run_id;
      const neg = id ? negotiationOf(id) : null;
      return resolveGridPrice(neg?.options?.decision_id === options.decision_id ? neg : options, kind, price);
    },
    evidence: (id, bar) => api.getRunEvidence(bar === undefined ? { runId: id } : { runId: id, bar }) as Promise<RunEvidence>,
    sourceLine: askSourceLine,
    attention: (accountId) => api.getAttention({ accountId }) as Promise<Attention>,
    deskTitles: (att, e) => deskQueueTitles(toDeskItems(att), e),
    candidates: async () => {
      const cached = store.candidates?.items;
      if (cached) return cached;
      if (!store.accountId) return [];
      return (await apiX.getLatestOpportunities(store.accountId)).items;
    },
    orders: (accountId) => apiX.listOrders(accountId),
    summary: (accountId) => apiX.getAccountSummary(accountId),
    routingSummary: () => apiX.getModelRoutingSummary(env),
  };
  return ref;
}
