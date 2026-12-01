/**
 * The desk's decision queue (v8 `deskQueue()`), fed only by `getAttention` (rulings §3). The pure half
 * (`toDeskItems`, `deskQueueTitles`, `deskGuard`, `reselect`) is shared with Ask's "What needs me" (E).
 * Nothing here does money arithmetic: quantities and prices are shown as the server sends them.
 */
import { useEffect, useRef, useSyncExternalStore } from 'react';
import { api, type Schemas } from '../../api/client';
import { useRefreshOnMove } from '../../state/hooks';
import { useSharedRead } from '../../state/reads';
import { useStore } from '../../state/store';

/* ---------- attention (A §4.6) ---------- */

type Watermark = Schemas['AccountSummary']['watermark'];
export type Attention = Schemas['Attention'];
export type AttentionItem = Schemas['AttentionItem'];

export type DeskItem =
  | { kind: 'decision'; key: `decision:${string}`; runId: string; decisionId: string; displayId: string; symbol: string; expiresAt: string }
  | {
      kind: 'unprotected';
      key: `unprotected:${string}`;
      runId: string;
      displayId: string;
      symbol: string;
      held: number;
      confirmed: number;
      working: number | null;
      workingLimit: string | null;
    }
  | { kind: 'entries_paused'; key: 'entries_paused' }
  | { kind: 'mandate_paused'; key: `paused:${string}`; mandateId: string; name: string }
  | { kind: 'models_staged'; key: 'staged'; staged: number };

/** A's items in server order, each with a stable key. Unknown kinds are skipped. */
export function toDeskItems(att: Pick<Attention, 'items'>): DeskItem[] {
  const out: DeskItem[] = [];
  for (const it of att.items) {
    switch (it.kind) {
      case 'decision':
        out.push({
          kind: 'decision',
          key: `decision:${it.decision_id}`,
          runId: it.run_id,
          decisionId: it.decision_id,
          displayId: it.display_id,
          symbol: it.symbol,
          expiresAt: it.expires_at,
        });
        break;
      case 'unprotected':
        out.push({
          kind: 'unprotected',
          key: `unprotected:${it.run_id}`,
          runId: it.run_id,
          displayId: it.display_id,
          symbol: it.symbol,
          held: it.held_qty,
          confirmed: it.confirmed_protective_qty,
          working: it.working_qty ?? null,
          workingLimit: it.working_limit_price ?? null,
        });
        break;
      case 'entries_paused':
        out.push({ kind: 'entries_paused', key: 'entries_paused' });
        break;
      case 'mandate_paused':
        out.push({ kind: 'mandate_paused', key: `paused:${it.mandate_id}`, mandateId: it.mandate_id, name: it.mandate_name });
        break;
      case 'models_staged':
        if (it.staged > 0) out.push({ kind: 'models_staged', key: 'staged', staged: it.staged });
        break;
    }
  }
  return out;
}

/** The single title table of the queue (mock `deskQueue()` titles). */
export const deskItemTitle = (item: DeskItem, env: 'paper' | 'live'): string => {
  switch (item.kind) {
    case 'decision':
      return 'Approve or decline a ' + env + ' order';
    case 'unprotected':
      return 'Shares held without a confirmed stop';
    case 'entries_paused':
    case 'mandate_paused':
      return 'A mandate is paused';
    case 'models_staged':
      return 'Model changes are staged';
  }
};

export const deskQueueTitles = (items: DeskItem[], env: 'paper' | 'live'): string[] => items.map((i) => deskItemTitle(i, env));

/** The bold line of the staged-models item (mock plural rule). */
export const stagedLine = (n: number): string => n + ' agent' + (n > 1 ? 's have' : ' has') + ' a staged model change';

/* ---------- the all-clear guard (B §6) ---------- */

export type GuardState = 'loading' | 'error' | 'items' | 'clear' | 'stale' | 'mismatch';
export interface GuardInput {
  items?: DeskItem[];
  watermark?: Watermark;
  error?: string;
  summary?: Pick<Schemas['AccountSummary'], 'pending_approvals' | 'partial_fill_unprotected' | 'watermark'>;
}

/**
 * What the queue may show. Items always show. All-clear needs both reads loaded, the same watermark and
 * counts that agree with the summary; otherwise "Loading…" (`loading`, `stale`), a refresh `Notice`
 * (`mismatch`) or the error (`error`). Never all-clear on doubt.
 */
export function deskGuard({ items, watermark, error, summary }: GuardInput): GuardState {
  if (items?.length) return 'items';
  if (error) return 'error';
  if (!items || !summary) return 'loading';
  if (watermark !== summary.watermark) return 'stale';
  if (summary.pending_approvals !== 0 || !!summary.partial_fill_unprotected) return 'mismatch';
  return 'clear';
}

/* ---------- selection by key (B §7) ---------- */

export interface Selection {
  key: string | null;
  index: number;
}

/**
 * Index of the selected item in `items`: the selected key where it still is; else, when `preferRunId`
 * names a queued decision (a requote's new run), that decision; else what now sits at the old index, clamped.
 */
export function reselect(items: readonly DeskItem[], sel: Selection, preferRunId?: string | null): number {
  if (!items.length) return 0;
  const byKey = sel.key ? items.findIndex((i) => i.key === sel.key) : -1;
  if (byKey >= 0) return byKey;
  if (preferRunId) {
    const byRun = items.findIndex((i) => i.kind === 'decision' && i.runId === preferRunId);
    if (byRun >= 0) return byRun;
  }
  return Math.max(0, Math.min(sel.index, items.length - 1));
}

let selection: Selection = { key: null, index: 0 };
let follow: string | null = null;
const listeners = new Set<() => void>();
const emit = () => listeners.forEach((l) => l());
const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => void listeners.delete(l);
};

/** Select the decision of `runId` once it is queued (after a requote, the new run). */
export function followDeskRun(runId: string): void {
  follow = runId;
  emit();
}

export function resetDeskSelection(): void {
  selection = { key: null, index: 0 };
  follow = null;
  emit();
}

/**
 * The selected item of the queue, kept by key across refreshes; `step(±1)` is the mock's `deskNav`. When the
 * selected item leaves, a queued decision of `fallbackRunId` (the run the Room selected, e.g. after a requote) wins.
 */
export function useDeskIndex(items: readonly DeskItem[], fallbackRunId?: string | null): { index: number; step: (d: number) => void } {
  const sel = useSyncExternalStore(subscribe, () => selection);
  const followed = useSyncExternalStore(subscribe, () => follow);
  // the Room's run only replaces a selection that vanished, never the first render (the mock opens at item 1)
  const pref = followed ?? (sel.key !== null ? fallbackRunId : null);
  const index = reselect(items, sel, pref);
  const key = items[index]?.key ?? null;
  useEffect(() => {
    if (key !== selection.key || index !== selection.index) selection = { key, index };
    if (followed && items.some((i) => i.kind === 'decision' && i.runId === followed)) follow = null;
  }, [key, index, followed, items]);
  return {
    index,
    step: (d) => {
      const next = Math.max(0, Math.min(index + d, items.length - 1));
      selection = { key: items[next]?.key ?? null, index: next };
      follow = null;
      emit();
    },
  };
}

/* ---------- the read ---------- */

// TODO(A2d): use `apiX.getAttention` if A2d adds a positional wrapper.
const getAttention = (accountId: string): Promise<Attention> => api.getAttention({ accountId }) as Promise<Attention>;

/**
 * The queue of the current book: one shared read per account and book, refreshed when the account moves.
 * A watermark that differs from the summary's, or counts that disagree, are re-read once per pair.
 */
export function useDeskQueue() {
  const { accountId, summary, mode, refetch } = useStore();
  // maxAge 0: every mount re-reads. A change made elsewhere (another tab or client discarding staged models, resuming a
  // mandate) sends no run event and moves no watermark, so a cached read could otherwise say something still needs you
  const read = useSharedRead<Attention>(accountId ? `attention:${accountId}:${mode}` : undefined, () => getAttention(accountId!), 0);
  useRefreshOnMove(summary?.watermark, read.reload);
  // the same for a person coming back to the window
  const reload = useRef(read.reload);
  reload.current = read.reload;
  useEffect(() => {
    const again = () => void (document.visibilityState !== 'hidden' && reload.current());
    window.addEventListener('focus', again);
    document.addEventListener('visibilitychange', again);
    return () => {
      window.removeEventListener('focus', again);
      document.removeEventListener('visibilitychange', again);
    };
  }, []);
  const att = read.data && read.data.account_id === accountId ? read.data : undefined;
  const items = att ? toDeskItems(att) : undefined;
  const guard = deskGuard({ items, watermark: att?.watermark, error: read.error, summary });
  // the counts the summary reports, against the items: a disagreement is re-read once per watermark pair (B §6)
  const decisions = items?.filter((i) => i.kind === 'decision').length;
  const disagree =
    !!items &&
    !!summary &&
    att?.watermark === summary.watermark &&
    (decisions !== summary.pending_approvals || items.some((i) => i.kind === 'unprotected') !== !!summary.partial_fill_unprotected);
  const reason = guard === 'stale' || guard === 'mismatch' ? guard : disagree ? 'disagree' : null;
  const tried = useRef<string>('');
  useEffect(() => {
    if (!reason) return;
    const pair = `${reason}:${att?.watermark}:${summary?.watermark}`;
    if (tried.current === pair) return;
    tried.current = pair;
    // B §6: re-read the attention, and the summary when the counts disagree or it is the older read; never the runs
    void read.reload();
    if (reason !== 'stale' || (att && summary && att.watermark > summary.watermark)) void refetch(['summary']);
  }, [reason, att, summary, read, refetch]);
  return { items: items ?? [], ready: !!items && !!summary, error: read.error, guard, reload: read.reload };
}
