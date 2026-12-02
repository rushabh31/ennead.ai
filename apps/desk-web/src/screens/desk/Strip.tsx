/** Mock `desk()` strip: five account stats and "New research run" (v8 addendum #4 keeps stats → `.grow` → button). */
import { useStore } from '../../state/store';
import { useLiveHealth } from '../admin/data';
import { moneyStr, smoney } from '../../ui/format';
import { Btn, Empty, Notice } from '../../ui/primitives';
import { isNeg, startRun } from './data';

interface MarketValuation {
  at_cost_lots?: number;
  trades_without_final_receipt?: number;
}

const Stat = ({ label, children }: { label: string; children: React.ReactNode }) => (
  <div className="stat">
    <span className="eyebrow">{label}</span>
    {children}
  </div>
);

const plural = (n: number, word: string) => n + ' ' + word + (n === 1 ? '' : 's');

export function Strip() {
  // R-H 9: the book named here is the store's (`mode`), the one `summary` was read for. The Paper / Live switch
  // (theme/book) can be a frame ahead of the store, and a label taken from it would put "Live equity" over paper figures.
  const { summary, errors, liveAccess, mode: env } = useStore();
  const liveHealth = useLiveHealth(env === 'live');
  if (!summary)
    return (
      <section className="card strip" aria-label="Account at a glance">
        {errors.summary ? <Notice>{errors.summary}</Notice> : <Empty>Loading…</Empty>}
      </section>
    );
  const net = summary.net_trade_contribution;
  // FIX-MKT2 (deviation desk-market-valuation): Market lots without a fresh mark and Market trades without a final receipt
  const mv = (summary as { market_valuation?: MarketValuation }).market_valuation;
  const atCost = mv?.at_cost_lots ?? 0;
  const unreceipted = mv?.trades_without_final_receipt ?? 0;
  return (
    <section className="card strip" aria-label="Account at a glance">
      <Stat label={(env === 'live' ? 'Live' : 'Paper') + ' equity'}>
        <b>{moneyStr(summary.equity)}</b>
      </Stat>
      <Stat label="Available">
        <b>{moneyStr(summary.available)}</b>
      </Stat>
      <Stat label="Reserved">
        <b>{moneyStr(summary.reserved)}</b>
      </Stat>
      <Stat label="Net after all costs">
        <b className={isNeg(net) ? 'neg' : 'pos'}>{smoney(net)}</b>
      </Stat>
      <Stat label="Loss headroom today">
        <b>{summary.daily_loss ? moneyStr(summary.daily_loss.headroom) : '—'}</b>
      </Stat>
      {atCost > 0 ? (
        <Stat label="Carried at cost">
          <b>{plural(atCost, 'Market lot')}</b>
        </Stat>
      ) : null}
      {unreceipted > 0 ? (
        <Stat label="Not yet receipted">
          <b>{plural(unreceipted, 'Market trade')}</b>
        </Stat>
      ) : null}
      <span className="grow" />
      <Btn label="New research run" action="newRun" onClick={() => startRun(env === 'live', !!liveAccess?.live_ready, liveHealth?.live?.mode === 'exits_only')} />
    </section>
  );
}
