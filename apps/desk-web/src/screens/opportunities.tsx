/** Prototype `opportunities()` (reference line 626). */
import { api } from '../api/client';
import { copy } from '../copy';
import { useMarketConnection, useUniverse } from '../state/connections';
import { useLoad } from '../state/hooks';
import { useSharedRead } from '../state/reads';
import { useStore } from '../state/store';
import { Card, Empty, Head, LinkTo, Notice } from '../ui/primitives';
import { FILTERS, useFilter, zoned } from './desk/data';
import { OppRows, type Passed } from './desk/OppRows';

/**
 * Rust design UI1: candidates the desk passed on outside the ranking, one per symbol with its latest reason: selection
 * funnel rows that did not qualify and missed opportunities. A symbol the ranking lists keeps its ranked row.
 * The funnel read is the account's latest session (the server's default), oldest bar first, so it follows `next_cursor`.
 * shortcut: at most FUNNEL_PAGES funnel pages and the first (newest) page of missed opportunities; raise the bound if a
 * session outgrows it.
 */
const FUNNEL_PAGES = 10;

async function latestFunnel(accountId: string) {
  const items = [];
  let cursor: string | undefined;
  for (let i = 0; i < FUNNEL_PAGES; i++) {
    const page = await api.listSelectionFunnel({ accountId, ...(cursor ? { cursor } : {}) });
    items.push(...page.items);
    cursor = page.next_cursor ?? undefined;
    if (!cursor) break;
  }
  return { items };
}

function usePassed(accountId: string | undefined, ranked: readonly string[]): Passed[] {
  const funnel = useSharedRead(accountId ? 'funnel:' + accountId : undefined, () => latestFunnel(accountId!));
  const missed = useSharedRead(accountId ? 'missed:' + accountId : undefined, () => api.listMissedOpportunities({ accountId: accountId! }));
  const latest = new Map<string, { code: string; at: string }>();
  const add = (sym: string, code: string | null, at: string) => {
    if (code && !ranked.includes(sym) && !(at < (latest.get(sym)?.at ?? ''))) latest.set(sym, { code, at });
  };
  for (const f of funnel.data?.items ?? []) if (!f.qualified) add(f.symbol, f.reason_code ?? f.pairs.find((p) => p.code)?.code ?? null, f.as_of);
  for (const m of missed.data?.items ?? []) add(m.symbol, m.code, m.at);
  return [...latest].map(([sym, v]) => ({ sym, code: v.code }));
}

export default function OpportunitiesScreen() {
  useLoad(['candidates', 'prefs', 'summary']);
  const { candidates, prefs, errors, summary, mode, accountId } = useStore();
  const real = summary?.workspace_kind === 'real';
  // real desk 5.7: on the live book each candidate says whether it is in the live connection's universe
  const realLive = real && mode === 'live';
  const { connection } = useMarketConnection(realLive);
  const liveSymbols = useUniverse(connection?.connection_id, realLive).data?.symbols;
  const [filter, setFilter] = useFilter();
  const list = (candidates?.items ?? []).filter((c) => filter === 'All' || c.state === filter || (filter === 'Watchlist' && !!prefs?.watchlist?.includes(c.sym)));
  const passed = usePassed(accountId, (candidates?.items ?? []).map((c) => c.sym)).filter(
    (p) => filter === 'All' || filter === 'Skipped' || (filter === 'Watchlist' && !!prefs?.watchlist?.includes(p.sym)),
  );
  const tz = prefs?.timezone ?? 'America/New_York';
  const last = candidates?.last_evaluation_at ? zoned(candidates.last_evaluation_at, tz) : null;
  const next = candidates?.next_trigger;
  const sub = [
    last ? `Last evaluation ${last.time} ${last.zone}` : '',
    next ? 'next trigger on ' + next.charAt(0).toLowerCase() + next.slice(1) : '',
  ]
    .filter(Boolean)
    .join(' · ');
  return (
    <>
      <Head
        title={
          <>
            {'What is worth '}
            <em>a trade</em>
          </>
        }
        sub="Candidates are ranked first, then strategies within each instrument. Intraday horizon, USD. Skipped names stay visible with the reason."
      />
      <div className="tabs" role="group" aria-label="Filter">
        {FILTERS.map((k) => (
          <button type="button" className="tab" key={k} data-do="opfilter" data-arg={k} aria-pressed={k === filter} onClick={() => setFilter(k)}>
            {k + (k === 'Skipped' ? ' (no-trade)' : '')}
          </button>
        ))}
      </div>
      <Card title="Ranked candidates" sub={sub || undefined}>
        {!candidates ? (
          errors.candidates ? <Notice>{errors.candidates}</Notice> : <Empty>Loading…</Empty>
        ) : real && !candidates.last_evaluation_at ? (
          <Empty>{copy.deskStatus.oppsEmpty}</Empty>
        ) : list.length || passed.length ? (
          <>
            <OppRows list={list} passed={passed} liveSymbols={realLive ? liveSymbols : undefined} />
            {realLive ? (
              <div className="formactions">
                <LinkTo label={copy.deskStatus.openBrokers} route="brokers" />
              </div>
            ) : null}
          </>
        ) : (
          <Empty>No instruments in this view. Open a candidate and add it to your watchlist.</Empty>
        )}
      </Card>
    </>
  );
}
