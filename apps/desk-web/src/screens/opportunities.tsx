/** Prototype `opportunities()` (reference line 626). */
import { useLoad } from '../state/hooks';
import { useStore } from '../state/store';
import { Card, Empty, Head, Notice } from '../ui/primitives';
import { FILTERS, useFilter, zoned } from './desk/data';
import { OppRows } from './desk/OppRows';

export default function OpportunitiesScreen() {
  useLoad(['candidates', 'prefs']);
  const { candidates, prefs, errors } = useStore();
  const [filter, setFilter] = useFilter();
  const list = (candidates?.items ?? []).filter((c) => filter === 'All' || c.state === filter || (filter === 'Watchlist' && !!prefs?.watchlist?.includes(c.sym)));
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
        ) : list.length ? (
          <OppRows list={list} />
        ) : (
          <Empty>No instruments in this view. Open a candidate and add it to your watchlist.</Empty>
        )}
      </Card>
    </>
  );
}
