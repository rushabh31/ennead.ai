/** Trade receipts (port of src/screens/receipts.tsx). */
import { useState } from 'react';
import { api, type Schemas } from '../../../src/api/client';
import { copy } from '../../../src/copy';
import { names } from '../../../src/routes';
import { useQuery } from '../../../src/screens/f1/shared';
import { useStore } from '../../../src/state/store';
import { Button, Money, PageHead, Panel, Pill } from '../../design/primitives';
import { EmptyNote, RoomLink, RTable, Waiting } from './common';
import { ReceiptDialog } from './ReceiptDialog';

const t = copy.receipts;
type Row = Schemas['ReceiptRow'];

export function ReceiptsView({ rows, error, onOpen }: { rows: Row[] | undefined; error?: string; onOpen: (r: Row) => void }) {
  return (
    <Waiting data={rows} error={error} lines={4}>
      {(list) =>
        list.length ? (
          <RTable
            label={t.archive}
            rowKey={(r) => r.run_id}
            rows={list}
            columns={[
              {
                key: 'run',
                header: t.headers[0],
                lead: true,
                cell: (r) => <span className="w-strong">{r.display_id}</span>,
              },
              {
                key: 'status',
                header: t.headers[1],
                end: true,
                cell: (r) => (
                  <span className="w-inline">
                    <Pill>{r.status}</Pill>
                    {r.receipt_status === 'provisional' ? <Pill tone="plan">Provisional</Pill> : null}
                  </span>
                ),
              },
              { key: 'cash', header: t.headers[2], numeric: true, cell: (r) => <Money value={r.broker_cash_change} signed /> },
              { key: 'net', header: t.headers[3], numeric: true, cell: (r) => <Money value={r.net_contribution} signed /> },
              {
                key: 'open',
                header: <span className="d-sr">Action</span>,
                action: true,
                cell: (r) => (
                  <Button size="sm" onClick={() => onOpen(r)} aria-label={t.open + ' ' + r.display_id}>
                    {t.open}
                  </Button>
                ),
              },
            ]}
          />
        ) : (
          <EmptyNote>{t.empty}</EmptyNote>
        )
      }
    </Waiting>
  );
}

export function Receipts() {
  const { accountId, summary } = useStore();
  const receipts = useQuery(accountId, () => api.listReceipts({ accountId: accountId! }), summary);
  const [open, setOpen] = useState<Row | null>(null);
  return (
    <>
      <PageHead title={names.receipts} lede={t.sub} actions={<RoomLink kind="button">{t.openRoom}</RoomLink>} />
      <Panel title={t.archive} flush>
        <ReceiptsView rows={receipts.data?.items} error={receipts.error} onOpen={setOpen} />
      </Panel>
      <ReceiptDialog runId={open?.run_id} tradeId={open?.trade_id} onClose={() => setOpen(null)} />
    </>
  );
}
