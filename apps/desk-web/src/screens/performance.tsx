/** Reference `performance()` (mock line 750): four KPI tiles, the equity chart and the contribution table. */
import { copy } from '../copy';
import { moneyStr, smoney } from '../ui/format';
import { Card, Empty, Head, Kpi, Notice, Table } from '../ui/primitives';
import { m, sign, useBookData } from './book/data';
import { EquityChart } from './desk/EquityChart';

export default function PerformanceScreen() {
  const { performance: p, errors, env, summary } = useBookData(['performance', 'summary']);
  // real desk row 18: a real paper book trades real quotes, neither fixture sessions nor simulated
  const real = summary?.workspace_kind === 'real';
  return (
    <>
      <Head
        title={<em>Performance</em>}
        // R-H 13: live trades are real broker trades, neither fixture sessions nor simulated
        sub={real ? copy.deskStatus.performanceSub : (env === 'paper' ? 'Closed fixture trades' : 'Closed trades') + ' · attributed economics in USD' + (env === 'paper' ? ' · simulated results' : '')}
      />
      {!p ? (
        errors.performance ? <Notice>{errors.performance}</Notice> : <Empty>Loading…</Empty>
      ) : (
        <>
          <div className="kpis">
            <Kpi l="Gross realized" v={smoney(p.gross_realized)} f="Before fees" />
            <Kpi l="Broker fees" v={moneyStr(p.broker_fees)} f="Entry and exit fills" />
            <Kpi l="Model charges" v={moneyStr(p.model_charges)} f="Closed trades only" />
            <Kpi l="Net contribution" v={<span className={sign(p.net_contribution)}>{smoney(p.net_contribution)}</span>} f="After all allocated costs" />
          </div>
          <div className="stack">
            <EquityChart />
            <Card title="Contribution by strategy">
              <Table
                headers={['Strategy', 'Closed trades', 'Gross', 'Fees', 'Model + other', 'Net']}
                numCols={[1, 2, 3, 4, 5]}
                rowKeys={p.by_strategy.map((s) => s.strategy_label)}
                rows={p.by_strategy.map((s) => [
                  s.strategy_label,
                  String(s.closed_trades),
                  smoney(s.gross),
                  m(s.broker_fees),
                  m(s.model_and_other),
                  <span className={sign(s.net)}>{smoney(s.net)}</span>,
                ])}
              />
            </Card>
          </div>
        </>
      )}
    </>
  );
}
