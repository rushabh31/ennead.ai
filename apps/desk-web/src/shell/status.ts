/** Owner: F1. C-05: account status on the mode button, banners for abnormal states only. */
import { useLayoutEffect } from 'react';
import { copy } from '../copy';
import type { Store } from '../state/store';
import { dt, money } from '../ui/format';

const STALE_MS = 60_000;

/** The status line of the account. Money is the server's `available` (no client-side sums, R5-10). */
export function accountStatus({ summary }: Store): string | undefined {
  if (!summary) return undefined;
  return copy.status.title(
    copy.status.session[summary.market_session],
    Math.round(summary.data_age_ms / 1000),
    money(summary.available),
    summary.pending_approvals,
    copy.status.connection[summary.connection_health],
  );
}

/** Keys whose last good data stays on screen after a failed re-read: the notice says so and how old it is. */
const SHOWN = ['summary', 'runs', 'mandates', 'orders', 'receipts', 'candidates', 'performance', 'guards', 'activity'] as const;

/**
 * Last good data kept on screen while reads fail (FIX4-RATE): while the server's rate limit holds reads back, one notice
 * says data is shown from when and when the retry comes; otherwise a re-read that failed over existing data says so.
 */
export function staleNotice(store: Store, now = Date.now()): string | undefined {
  const at = (key: (typeof SHOWN)[number]) => store.receivedAt?.[key];
  const kept = SHOWN.filter((k) => store.errors?.[k] && store[k] !== undefined && at(k));
  const tz = store.prefs?.timezone;
  if (store.limitedUntil && store.limitedUntil > now) {
    const oldest = Math.min(...(kept.length ? kept : (['summary'] as const)).map((k) => at(k) ?? now));
    return copy.common.staleLimited(dt(oldest, tz), Math.max(1, Math.ceil((store.limitedUntil - now) / 1000)));
  }
  if (!kept.length) return undefined;
  const oldest = Math.min(...kept.map((k) => at(k)!));
  return copy.common.staleFailed(store.errors[kept[0]!]!, dt(oldest, tz));
}

export function banners(store: Store): string[] {
  const { summary, summaryAt, prefs } = store;
  const stale = staleNotice(store);
  if (!summary) return stale ? [stale] : [];
  const out: string[] = stale ? [stale] : [];
  if (summary.data_age_ms > STALE_MS)
    out.push(copy.status.stale(dt((summaryAt || Date.now()) - summary.data_age_ms, prefs?.timezone)));
  if (summary.connection_health !== 'ok')
    out.push(copy.status.degraded(copy.status.connection[summary.connection_health]));
  return [...out, ...deskBanners(store)];
}

/** Real desk 6.2 rows 7 and 19, from the desk status the Desk or Agent Room last read (abnormal states only). */
export function deskBanners({ deskStatus: s }: Store): string[] {
  if (!s) return [];
  const ds = copy.deskStatus;
  const out: string[] = [];
  if (s.feed.state === 'down') out.push(ds.feedDown);
  if (s.feed.state === 'stale') out.push(ds.feedStale(Math.round((s.feed.age_ms ?? 0) / 1000)));
  if (s.discovery.source_status.screener === 'unavailable') out.push(ds.screenerUnavailable);
  if (s.discovery.phase === 'failed') out.push(ds.scanFailed(s.discovery.last_error ?? null));
  // shortcut: a feed that is not `off` stands for "a non-simulator market connection is active" (a simulator install
  // runs no ingest); upgrade if desk-status ever carries the active connection's broker
  if (s.workspace_kind === 'demo' && s.feed.state !== 'off') out.push(ds.demoOnRealInstall);
  return out;
}

/**
 * Keeps one `.notice` per message right after the `.pagehead` of whatever screen is mounted,
 * without the screens having to know about it.
 */
export function useBanners(messages: string[]): void {
  const key = messages.join('\n');
  useLayoutEffect(() => {
    const main = document.querySelector('#main');
    if (!main || !key) return;
    const nodes = key.split('\n').map((message) => {
      const node = document.createElement('div');
      node.className = 'notice';
      node.textContent = message;
      return node;
    });
    const place = () => {
      // every screen opens with a page head; the v8 desk opens with its account strip
      let after = main.querySelector('.pagehead, .brief, section.strip');
      if (!after) return;
      for (const node of nodes) {
        if (after.nextSibling !== node) after.after(node);
        after = node;
      }
    };
    place();
    const observer = new MutationObserver(place);
    observer.observe(main, { childList: true, subtree: true });
    return () => {
      observer.disconnect();
      nodes.forEach((n) => n.remove());
    };
  }, [key]);
}
