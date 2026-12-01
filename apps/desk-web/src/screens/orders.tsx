/** Reference `orders()` (mock line 743): the partial-fill notice and the order journal. */
import { useEffect } from 'react';
import { isProvisional, ProvisionalPill } from '../components/ReceiptDialog';
import { useRefreshOnMove } from '../state/hooks';
import { useStore } from '../state/store';
import { moneyStr, smoney } from '../ui/format';
import { Btn, Card, Empty, Head, Notice, Pill, Table } from '../ui/primitives';
import { BOOK_REFRESH_MS, openRun, sign, useBookData } from './book/data';
import { openFlatten } from './book/FlattenDialog';

const ACTIVE = ['Accepted', 'Partial fill', 'Open', 'Exiting'];
const DASH = '—';
const stateClass = (status: string) => (status === 'Closed' ? '' : status === 'Partial fill' ? 'warn' : 'info');

export default function OrdersScreen() {
  const { orders, summary, errors, accountId, env } = useBookData(['orders', 'summary']);
  const rows = orders?.items.filter((r) => ACTIVE.includes(r.status) || r.status === 'Closed') ?? [];
  const partial = summary?.partial_fill_unprotected ? orders?.items.find((r) => r.status === 'Partial fill') : undefined;
  // a closed run whose receipt is still provisional says so beside its state (rulings §20). The journal row has no
  // receipt status: the archive's rows have it. They are read only while a closed run is listed, and are not polled:
  // read when the journal shows a closed run, and again when the account projection moves (at most every BOOK_REFRESH_MS)
  const store = useStore();
  const hasClosed = rows.some((r) => r.status === 'Closed');
  const ensureReceipts = () => (hasClosed ? store.ensure?.(['receipts']) : undefined);
  useEffect(() => {
    void ensureReceipts();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [hasClosed, env]);
  useRefreshOnMove(store.summary?.watermark, ensureReceipts, BOOK_REFRESH_MS);
  const provisional = new Set(
    (store.refreshing?.receipts ? [] : (store.receipts ?? [])).filter((x) => isProvisional(x.receipt_status)).map((x) => x.run_id),
  );
  return (
    <>
      <Head
        title={
          <>
            Positions <em>&amp; orders</em>
          </>
        }
        sub={'Confirmed ' + env + ' exposure, protection and the execution trace for each order.'}
      />
      {partial ? (
        <Notice cls="warn">
          {'Partial fill · ' + partial.shares_held + ' shares held, ' + partial.protection.confirmed_qty + ' confirmed protected. The protective stop is awaiting broker confirmation.'}
        </Notice>
      ) : null}
      <Card title="Order journal">
        {!orders ? (
          errors.orders ? <Notice>{errors.orders}</Notice> : <Empty>Loading…</Empty>
        ) : rows.length ? (
          <Table
            headers={['Run', 'Instrument', 'Order state', 'Held', 'Protected', 'Avg price', 'Mark', 'Market P&L', 'Actions']}
            numCols={[3, 4, 5, 6, 7]}
            rowKeys={rows.map((r) => r.run_id)}
            rows={rows.map((r) => {
              const protectedQty = r.protection.confirmed_qty;
              return [
                r.display_id,
                <strong>{r.instrument}</strong>,
                r.status === 'Closed' && provisional.has(r.run_id) ? (
                  <>
                    <Pill cl={stateClass(r.status)}>{r.status}</Pill>
                    <ProvisionalPill />
                  </>
                ) : (
                  <Pill cl={stateClass(r.status)}>{r.status}</Pill>
                ),
                <span className="mono">{r.shares_held}</span>,
                <span className={'mono ' + (protectedQty < r.shares_held ? 'neg' : '')}>{protectedQty}</span>,
                <span className="mono">{r.avg_entry_price ? moneyStr(r.avg_entry_price) : DASH}</span>,
                <span className="mono">{r.mark_price ? moneyStr(r.mark_price) : DASH}</span>,
                <span className={'mono ' + (r.market_pnl ? sign(r.market_pnl) : 'pos')}>{r.market_pnl ? smoney(r.market_pnl) : DASH}</span>,
                <div className="actions">
                  <Btn label="Inspect on chart" action="openRun" style_="sm" arg={r.display_id} onClick={() => openRun(r.run_id)} />
                  {ACTIVE.includes(r.status) && r.status !== 'Accepted' ? (
                    <Btn label="Flatten" action="flatten" style_="sm danger" arg={r.display_id} onClick={() => accountId && openFlatten(accountId, r)} />
                  ) : null}
                </div>,
              ];
            })}
          />
        ) : (
          <Empty>{'No ' + env + ' orders yet. Open the Agent Room to review the proposed entry.'}</Empty>
        )}
      </Card>
    </>
  );
}
