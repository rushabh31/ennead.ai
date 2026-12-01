/** Reference `receipts()` (mock line 744): the receipt archive. */
import { isProvisional, ProvisionalPill, showReceipt } from '../components/ReceiptDialog';
import { smoney } from '../ui/format';
import { Btn, Card, Empty, Head, Notice, Pill, Table } from '../ui/primitives';
import { sign, useBookData } from './book/data';

const DASH = '—';

export default function ReceiptsScreen() {
  const { receipts, errors, env } = useBookData(['receipts', 'summary']);
  return (
    <>
      <Head
        title={
          <>
            Trade <em>receipts</em>
          </>
        }
        sub="Reconciled fills, retained decisions and attributed costs."
      />
      <Card title="Receipt archive">
        {!receipts ? (
          errors.receipts ? <Notice>{errors.receipts}</Notice> : <Empty>Loading…</Empty>
        ) : receipts.length ? (
          <Table
            headers={['Run', 'Disposition', 'Broker cash change', 'Net contribution', '']}
            numCols={[2, 3]}
            rowKeys={receipts.map((r) => r.run_id)}
            rows={receipts.map((r) => [
              r.display_id,
              // a provisional receipt (a broker fee or model invoice still pending) says so beside its disposition (rulings §20)
              isProvisional(r.receipt_status) ? (
                <>
                  <Pill cl={r.status === 'Closed' ? '' : 'warn'}>{r.status}</Pill>
                  <ProvisionalPill />
                </>
              ) : (
                <Pill cl={r.status === 'Closed' ? '' : 'warn'}>{r.status}</Pill>
              ),
              r.broker_cash_change ? <span className={'mono ' + sign(r.broker_cash_change)}>{smoney(r.broker_cash_change)}</span> : DASH,
              r.net_contribution ? <span className={'mono ' + sign(r.net_contribution)}>{smoney(r.net_contribution)}</span> : DASH,
              <Btn
                label="Open receipt"
                action="receipt"
                style_="sm"
                arg={r.display_id}
                onClick={() => showReceipt(r.run_id, r.trade_id, { displayId: r.display_id, status: r.status })}
              />,
            ])}
          />
        ) : (
          <Empty>{'A receipt appears when a ' + env + ' position closes or a proposal is declined.'}</Empty>
        )}
      </Card>
    </>
  );
}
