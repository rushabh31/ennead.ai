/**
 * The negotiable plan (C §4–§6, rulings §1). The server sends the whole grid (`GET /v1/decisions/{id}/plan-options`);
 * a drag or arrow key only selects one of its `PlanPoint`s, so moving a level costs no request and the browser never
 * computes a loss, gap, reward, ratio or issue. Prices are compared as decimal strings (`ticks.ts`).
 *
 * One module-level store, shared by the Room, the Desk, Ask and the live review dialog:
 * - the grid per decision, refetched on any run event (coalesced per tick), on a mandate revision change and after a
 *   412/422 from approve;
 * - the draft per `(decision_id, proposal_digest)`, kept in sessionStorage (`desk.planDraft:{id}:{digest}`).
 */
import { useEffect, useMemo, useSyncExternalStore } from 'react';
import { apiX, planOverrideOf, readsCoolUntil, type Schemas } from '../api/client';
import { fetchRead, onWritten, peekRead, RETRY_MS } from '../state/reads';

/** the shared-reads key prefix of a decision's plan grid */
export const PLAN_READ = 'plan-options:';
import { announce } from '../shell/announce';
import { negate, normalize, type Level, type RoomData } from './data';
import { useRun } from './useRun';
import { absDiffScaled, compareDecimal, isDecimalString, sameDecimal } from './ticks';
import { onResetUi, useUi } from './uiState';

export type PlanPoint = Schemas['PlanPoint'];
export type PlanOptions = Schemas['PlanOptions'];
export type PlanIssue = Schemas['PlanIssue'];
export type PlanKind = 'stop' | 't2';

export interface Draft {
  stop: string;
  target2: string | null;
}
export interface PlanOverride {
  stop_trigger: string;
  target2: string | null;
  terms_digest: string;
}
export interface Negotiation {
  options: PlanOptions | null;
  loading: boolean;
  /** grid fetch error (server message) */
  error: string | null;
  editable: boolean;
  notEditableReason: string | null;
  /** distinct grid values, ascending */
  stops: string[];
  targets: string[];
  draft: Draft | null;
  /** the selected point (draft or crew); null only before the first grid */
  point: PlanPoint | null;
  /** `current` from a 412, shown until the grid refetch lands */
  conflict: PlanPoint | null;
  blocked: boolean;
  /** null when no draft or the draft equals the crew */
  override: PlanOverride | null;
  /** a stored draft exists but the grid has not resolved it yet: never approve the crew terms in its place */
  draftPending: boolean;
  setDraft(kind: PlanKind, price: string): void;
  nudge(kind: PlanKind, step: 1 | -1): void;
  reset(): void;
}

/** What the store needs to know about a run's decision (registered by whoever has the snapshot). */
export interface DecisionKey {
  runId: string;
  decisionId: string;
  proposalDigest: string;
  mandateRevision: number | null;
  /** `isAwaitingDecision`: the grid is fetched only then */
  pending: boolean;
  /** the snapshot's last event seq: a change means a run event arrived */
  seq: number;
}

export const DRAFT_PREFIX = 'desk.planDraft:';
export const DRAFT_CLEARED = 'The crew’s plan changed. Your change was cleared.';
const draftKey = (decisionId: string, digest: string) => DRAFT_PREFIX + decisionId + ':' + digest;

// ---- store ----------------------------------------------------------------------------------------------------

interface Grid {
  /** `${digest}|${revision}` the options belong to */
  key: string;
  options: PlanOptions | null;
  loading: boolean;
  error: string | null;
  conflict: PlanPoint | null;
  scheduled: boolean;
  seq: number | null;
  /** the retry of a passing failure */
  retry?: ReturnType<typeof setTimeout>;
}

const keys = new Map<string, DecisionKey>();
const grids = new Map<string, Grid>();
const drafts = new Map<string, Draft | null>();
const listeners = new Set<() => void>();
let version = 0;

const emit = () => {
  version++;
  listeners.forEach((l) => l());
};
const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => void listeners.delete(l);
};

function storage(): Storage | null {
  try {
    return typeof sessionStorage === 'undefined' ? null : sessionStorage;
  } catch {
    return null;
  }
}

function readDraft(decisionId: string, digest: string): Draft | null {
  const k = draftKey(decisionId, digest);
  if (drafts.has(k)) return drafts.get(k) ?? null;
  let d: Draft | null = null;
  try {
    const raw = storage()?.getItem(k);
    const v = raw ? (JSON.parse(raw) as Draft) : null;
    if (v && typeof v.stop === 'string' && isDecimalString(v.stop)) d = { stop: v.stop, target2: v.target2 ?? null };
  } catch {
    d = null;
  }
  drafts.set(k, d);
  return d;
}

function writeDraft(decisionId: string, digest: string, d: Draft | null): void {
  const k = draftKey(decisionId, digest);
  drafts.set(k, d);
  const s = storage();
  try {
    if (d) s?.setItem(k, JSON.stringify(d));
    else s?.removeItem(k);
  } catch {
    /* storage full or blocked: the mirror still holds the draft for this tab */
  }
  emit();
}

/** every stored key of a decision (any digest) */
function draftKeysOf(decisionId: string): string[] {
  const prefix = DRAFT_PREFIX + decisionId + ':';
  const out = new Set([...drafts.keys()].filter((k) => k.startsWith(prefix)));
  const s = storage();
  if (s) for (let i = 0; i < s.length; i++) if (s.key(i)?.startsWith(prefix)) out.add(s.key(i)!);
  return [...out];
}

/** Drop the drafts of other digests for this decision (a new proposal digest makes them stale). */
function dropOtherDigests(decisionId: string, digest: string): void {
  const keep = draftKey(decisionId, digest);
  for (const k of draftKeysOf(decisionId))
    if (k !== keep) {
      drafts.delete(k);
      storage()?.removeItem(k);
    }
}

/** Clear every draft of a decision (approve, decline or requote success; the decision left pending_approval). */
export function clearDrafts(decisionId: string): void {
  const list = draftKeysOf(decisionId);
  if (!list.length) return;
  for (const k of list) {
    drafts.set(k, null);
    storage()?.removeItem(k);
  }
  emit();
}

/**
 * Every read here is one the store decided to make (a run event, a revision change, a 412/422), so it skips the
 * client's grid cache (`fresh`); the store coalesces and keeps the grid itself.
 */
async function fetchPlanOptions(decisionId: string): Promise<PlanOptions> {
  const k = keys.get(decisionId);
  return apiX.planOptions(decisionId, {
    fresh: true,
    ...(k ? { runId: k.runId, expect: { proposal_digest: k.proposalDigest, ...(k.mandateRevision !== null ? { mandate_revision: k.mandateRevision } : {}) } } : {}),
  }) as Promise<PlanOptions>;
}


function gridOf(decisionId: string): Grid {
  let g = grids.get(decisionId);
  if (!g) {
    g = { key: '', options: null, loading: false, error: null, conflict: null, scheduled: false, seq: null };
    grids.set(decisionId, g);
  }
  return g;
}

/** After a grid lands: a draft with no matching point is dropped and announced. */
function resolveDraftAgainst(k: DecisionKey, options: PlanOptions): void {
  const d = readDraft(k.decisionId, k.proposalDigest);
  if (!d) return;
  if (!pointAt(options, d.stop, d.target2)) {
    writeDraft(k.decisionId, k.proposalDigest, null);
    announce(DRAFT_CLEARED);
  }
}

const readKey = (decisionId: string) => PLAN_READ + decisionId;

/**
 * One grid read through the shared reads layer (`state/reads.ts`): concurrent and queued reads coalesce there, a
 * 429 waits out Retry-After in the client, and a failed read keeps the last good grid. A passing failure (429,
 * unreachable, 5xx) is retried on its own while the decision is still pending: a 429 once the client's cool-down has
 * passed, anything else after `RETRY_MS`.
 */
function load(decisionId: string): void {
  const g = gridOf(decisionId);
  clearTimeout(g.retry);
  g.retry = undefined;
  g.loading = true;
  emit();
  const key = readKey(decisionId);
  void fetchRead(key, () => fetchPlanOptions(decisionId), 0).then(() => {
    if (grids.get(decisionId) !== g) return; // reset while in flight
    const st = peekRead<PlanOptions>(key);
    g.loading = false;
    if (st.error) {
      g.error = st.error;
      if (st.transient) {
        const at = st.limited ? Math.max(readsCoolUntil(), (st.failedAt ?? 0) + 250) : (st.failedAt ?? 0) + RETRY_MS;
        g.retry = setTimeout(() => {
          g.retry = undefined;
          if (keys.get(decisionId)?.pending) load(decisionId);
        }, Math.max(0, at - Date.now()));
      }
    } else if (st.data) {
      const options = st.data;
      const k = keys.get(decisionId);
      g.options = options;
      g.key = options.proposal_digest + '|' + options.mandate_revision;
      g.error = null;
      g.conflict = null;
      if (k) resolveDraftAgainst(k, options);
    }
    emit();
  });
}

/**
 * A person's write (a mandate or account pause or resume, a limit edit) can change every pending grid's gates:
 * re-read them.
 */
onWritten(() => {
  for (const k of keys.values()) if (k.pending) refetchPlanOptions(k.decisionId);
});

/** One GET per tick for a decision, however many events or callers asked. */
export function refetchPlanOptions(decisionId: string): void {
  const g = gridOf(decisionId);
  if (g.scheduled) return;
  g.scheduled = true;
  setTimeout(() => {
    g.scheduled = false;
    load(decisionId);
  }, 0);
}

/** Register a run's decision. Fetches (or refetches) the grid when it is pending and something changed. */
export function registerDecision(k: DecisionKey): void {
  const before = keys.get(k.decisionId);
  keys.set(k.decisionId, k);
  if (!k.pending) {
    if (before?.pending) clearDrafts(k.decisionId);
    return;
  }
  const g = gridOf(k.decisionId);
  const wanted = k.proposalDigest + '|' + k.mandateRevision;
  const changed = !before || before.proposalDigest !== k.proposalDigest || before.mandateRevision !== k.mandateRevision;
  if (changed) dropOtherDigests(k.decisionId, k.proposalDigest);
  if (changed || g.seq !== k.seq || (!g.options && !g.loading && !g.error) || (g.options && g.key !== wanted)) {
    g.seq = k.seq;
    refetchPlanOptions(k.decisionId);
  }
}

/** The key a RoomData gives (null without a decision). */
export function decisionKeyOf(d: RoomData): DecisionKey | null {
  const dec = d.decision;
  if (!dec) return null;
  return {
    runId: d.runId,
    decisionId: dec.decision_id,
    proposalDigest: dec.proposal_digest,
    mandateRevision: d.snap.run.mandate_revision ?? null,
    pending: d.pending,
    seq: d.snap.last_seq,
  };
}

const keyOfRun = (runId: string): DecisionKey | undefined => [...keys.values()].find((k) => k.runId === runId);

/** A grid another screen already fetched (Ask): shared with the Room and the Desk. */
export function primePlanOptions(runId: string, options: PlanOptions): void {
  let k = keyOfRun(runId);
  if (!k) {
    k = {
      runId,
      decisionId: options.decision_id,
      proposalDigest: options.proposal_digest,
      mandateRevision: options.mandate_revision,
      pending: options.editable,
      seq: -1,
    };
    keys.set(k.decisionId, k);
  }
  const g = gridOf(options.decision_id);
  g.options = options;
  g.key = options.proposal_digest + '|' + options.mandate_revision;
  g.error = null;
  if (k) resolveDraftAgainst(k, options);
  emit();
}

/** A 412 PRECONDITION_FAILED's `current`: shown at once, then the grid is refetched. */
export function setConflict(decisionId: string, point: PlanPoint | null): void {
  gridOf(decisionId).conflict = point;
  emit();
  if (point) refetchPlanOptions(decisionId);
}

export function resetNegotiation(): void {
  for (const g of grids.values()) clearTimeout(g.retry);
  keys.clear();
  grids.clear();
  drafts.clear();
  const s = storage();
  if (s) {
    const list: string[] = [];
    for (let i = 0; i < s.length; i++) if (s.key(i)?.startsWith(DRAFT_PREFIX)) list.push(s.key(i)!);
    list.forEach((k) => s.removeItem(k));
  }
  emit();
}
onResetUi(resetNegotiation);

// ---- grid lookup ----------------------------------------------------------------------------------------------

const sameT2 = (a: string | null, b: string | null) => (a === null || b === null ? a === b : sameDecimal(a, b));

/** The point whose stop and target2 both match (decimal-string equality). */
export function pointAt(options: PlanOptions, stop: string, target2: string | null): PlanPoint | undefined {
  return options.points.find((p) => sameDecimal(p.stop_trigger, stop) && sameT2(p.target2, target2));
}

const distinct = (values: string[]) => {
  const out: string[] = [];
  for (const v of [...values].sort(compareDecimal)) if (!out.length || !sameDecimal(out.at(-1)!, v)) out.push(v);
  return out;
};
export const stopsOf = (o: PlanOptions | null): string[] => (o ? distinct(o.points.map((p) => p.stop_trigger)) : []);
export const targetsOf = (o: PlanOptions | null): string[] =>
  o && o.bounds.target2 ? distinct(o.points.flatMap((p) => (p.target2 === null ? [] : [p.target2]))) : [];

export type GridResolution =
  | { exact: PlanPoint }
  | { nearest: PlanPoint; reason: 'out_of_bounds' | 'off_grid'; bound?: 'min' | 'max' };

/**
 * The one place a typed price becomes a grid point. Decimal-string comparison over `points[]`, no float maths.
 * It holds the other axis at the current draft value (or the crew's) and searches that slice of the grid.
 *  - exact: a point whose value for `kind` equals `price`
 *  - out_of_bounds: below min or above max → the point at that bound, with `bound`
 *  - off_grid: inside the bounds but not on a step → the nearest point; a tie goes to the lower price
 * null: no grid, `t2` while `bounds.target2` is null, or `price` is not a decimal string.
 */
export function resolveGridPrice(src: Negotiation | PlanOptions, kind: PlanKind, price: string): GridResolution | null {
  const options = 'points' in src ? src : src.options;
  if (!options || !isDecimalString(price)) return null;
  if (kind === 't2' && !options.bounds.target2) return null;
  const draft = 'points' in src ? null : src.draft;
  const crew = options.crew;
  const heldStop = draft?.stop ?? crew.stop_trigger;
  const heldT2 = draft ? draft.target2 : crew.target2;
  const slice = options.points
    .filter((p) => (kind === 'stop' ? sameT2(p.target2, heldT2) : sameDecimal(p.stop_trigger, heldStop)))
    .map((p) => ({ p, v: kind === 'stop' ? p.stop_trigger : p.target2! }))
    .sort((a, b) => compareDecimal(a.v, b.v));
  if (!slice.length) return null;
  const exact = slice.find((x) => sameDecimal(x.v, price));
  if (exact) return { exact: exact.p };
  const lo = slice[0]!;
  const hi = slice.at(-1)!;
  if (compareDecimal(price, lo.v) < 0) return { nearest: lo.p, reason: 'out_of_bounds', bound: 'min' };
  if (compareDecimal(price, hi.v) > 0) return { nearest: hi.p, reason: 'out_of_bounds', bound: 'max' };
  let best = lo;
  let bestD = absDiffScaled(lo.v, price);
  for (const x of slice.slice(1)) {
    const dd = absDiffScaled(x.v, price);
    // ascending order: a tie keeps the lower price
    if (dd < bestD) {
      best = x;
      bestD = dd;
    }
  }
  return { nearest: best.p, reason: 'off_grid' };
}

// ---- negotiation snapshot -------------------------------------------------------------------------------------

function negotiationFor(k: DecisionKey | undefined): Negotiation {
  const g = k ? grids.get(k.decisionId) : undefined;
  const options = g?.options && k && g.options.decision_id === k.decisionId ? g.options : null;
  // drafts are keyed by the decision's proposal digest (the grid echoes it; the decision is the source)
  const digest = k?.proposalDigest ?? options?.proposal_digest;
  const stored = k && digest ? readDraft(k.decisionId, digest) : null;
  const stops = stopsOf(options);
  const targets = targetsOf(options);
  const crew = options?.crew ?? null;
  const draftPoint = options && stored ? pointAt(options, stored.stop, stored.target2) : undefined;
  const draft = stored && (!options || draftPoint) ? stored : null;
  const conflict = g?.conflict ?? null;
  const point = conflict ?? draftPoint ?? crew;
  const ov = draft && options && point ? planOverrideOf(options, point) : undefined;
  const override: PlanOverride | null = ov ? { stop_trigger: ov.stop_trigger, target2: ov.target2 ?? null, terms_digest: ov.terms_digest } : null;

  const set = (next: Draft | null) => {
    // a 412's fresh point is showing and the grid it came from has not landed yet: the grid on hand is stale, so a
    // new draft would resolve to an old digest and draw a second 412. Edits wait for the refetch (handles hidden).
    if (!k || !options || conflict) return;
    const isCrew = next && crew && sameDecimal(next.stop, crew.stop_trigger) && sameT2(next.target2, crew.target2);
    writeDraft(k.decisionId, digest ?? options.proposal_digest, isCrew ? null : next);
  };
  const current = (): Draft | null =>
    crew ? { stop: draft?.stop ?? crew.stop_trigger, target2: draft ? draft.target2 : crew.target2 } : null;
  const setDraft = (kind: PlanKind, price: string) => {
    const cur = current();
    if (!cur || !isDecimalString(price)) return;
    const list = kind === 'stop' ? stops : targets;
    const v = list.find((x) => sameDecimal(x, price));
    if (v === undefined) return;
    set(kind === 'stop' ? { ...cur, stop: v } : { ...cur, target2: v });
  };
  const nudge = (kind: PlanKind, step: 1 | -1) => {
    const cur = current();
    if (!cur) return;
    const list = kind === 'stop' ? stops : targets;
    const at = kind === 'stop' ? cur.stop : cur.target2;
    if (at === null || !list.length) return;
    const i = list.findIndex((x) => sameDecimal(x, at));
    const j = Math.max(0, Math.min(list.length - 1, (i < 0 ? 0 : i) + step));
    setDraft(kind, list[j]!);
  };
  const reset = () => {
    if (!k) return;
    gridOf(k.decisionId).conflict = null;
    clearDrafts(k.decisionId);
    announce('Back to the crew’s plan.');
  };
  return {
    options,
    loading: g?.loading ?? false,
    error: g?.error ?? null,
    editable: (options?.editable ?? false) && !conflict,
    notEditableReason: options?.not_editable_reason ?? null,
    stops,
    targets,
    draft,
    point,
    conflict,
    blocked: point?.blocking ?? false,
    override,
    draftPending: !!stored && !options,
    setDraft,
    nudge,
    reset,
  };
}

/** The current negotiation of a run, outside React (Ask, the review dialog's approve). */
export const negotiationOf = (runId: string): Negotiation => negotiationFor(keyOfRun(runId));

/**
 * The negotiation for a run. `key` registers the run's decision (the Room and the Desk pass it from their snapshot);
 * without it the hook reads whatever another screen registered.
 */
export function useNegotiation(runId: string | undefined, key?: DecisionKey | null): Negotiation {
  const v = useSyncExternalStore(subscribe, () => version);
  // the one-argument form (Ask, a static chart) follows the shared run feed itself, so run events refetch the grid and
  // an answered decision clears the draft even when no Room or Desk is mounted (the feed is shared: no extra request)
  const ui = useUi();
  const own = key === undefined && !!runId;
  const { snapshot } = useRun(own ? runId : undefined, own, ui.reload, { passive: true });
  const derived = useMemo(() => (snapshot && own ? decisionKeyOf(normalize(snapshot)) : null), [snapshot, own]);
  const k = key ?? derived;
  useEffect(() => {
    if (k) registerDecision(k);
  }, [k?.decisionId, k?.proposalDigest, k?.mandateRevision, k?.pending, k?.seq]); // eslint-disable-line react-hooks/exhaustive-deps
  return useMemo(
    () => negotiationFor(k ?? (runId ? keyOfRun(runId) : undefined)),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [v, runId, k?.decisionId, k?.proposalDigest],
  );
}

/**
 * For E's Ask. No network write: on an exact grid match it sets the draft; otherwise it changes nothing and returns
 * the resolution (nearest point and bound) for Ask to word. C never clamps.
 */
export function applyPlanEdit(
  runId: string,
  kind: PlanKind,
  price: string,
): { ok: true; point: PlanPoint } | { ok: false; resolution: GridResolution | null; reason: string } {
  const neg = negotiationOf(runId);
  if (!neg.options) return { ok: false, resolution: null, reason: 'The plan grid is not loaded yet.' };
  if (!neg.editable)
    return { ok: false, resolution: null, reason: neg.notEditableReason ?? 'This plan cannot be changed now.' };
  if (kind === 't2' && !neg.options.bounds.target2)
    return { ok: false, resolution: null, reason: 'This strategy has no second target.' };
  const resolution = resolveGridPrice(neg, kind, price);
  if (!resolution) return { ok: false, resolution: null, reason: 'That is not a price.' };
  if (!('exact' in resolution))
    return {
      ok: false,
      resolution,
      reason: resolution.reason === 'out_of_bounds' ? 'That price is outside the plan’s bounds.' : 'That price is not on the plan’s grid.',
    };
  neg.setDraft(kind, kind === 'stop' ? resolution.exact.stop_trigger : resolution.exact.target2!);
  return { ok: true, point: resolution.exact };
}

/**
 * The plan levels with the selected point in place of the crew's stop and Target 2 (pending only: after the answer
 * the server's levels already follow `Decision.effective`). Prices and P&L are the point's strings.
 */
export function levelsAt(levels: Level[], point: PlanPoint | null | undefined): Level[] {
  if (!point) return levels;
  return levels.map((l) =>
    l.kind === 'stop'
      ? { ...l, price: point.stop_trigger, pnl: negate(point.planned_loss) }
      : l.kind === 'target2' && point.target2 !== null
        ? { ...l, price: point.target2, pnl: point.reward_target2 ?? l.pnl }
        : l,
  );
}
