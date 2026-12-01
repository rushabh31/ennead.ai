/** Positions & orders (port of src/screens/orders.tsx). */
import { api } from '../../../src/api/client';
import { copy } from '../../../src/copy';
import { names } from '../../../src/routes';
import { openRun, useQuery } from '../../../src/screens/f1/shared';
import { useStore } from '../../../src/state/store';
import { dt } from '../../../src/ui/format';
import { Button, Notice, PageHead, Panel, Pill } from '../../design/primitives';
import { EmptyNote, RoomLink, RTable, Waiting } from './common';
import { ACTIVE, ExposureCard, showExposure, type Journal } from './Exposure';

const t = copy.orders;

export function OrdersTable({ journal }: { journal: Journal }) {
  const rows = journal.items.filter((i) => ACTIVE.includes(i.status) || i.status === 'Closed');
  if (!rows.length) return <EmptyNote>{t.empty}</EmptyNote>;
  return (
    <RTable
      label={t.journal}
      rowKey={(i) => i.run_id}
      rows={rows}
      columns={[
        { key: 'run', header: t.headers[0], lead: true, cell: (i) => <span className="w-strong">{i.display_id}</span> },
        { key: 'inst', header: t.headers[1], cell: (i) => i.instrument },
        { key: 'state', header: t.headers[2], end: true, cell: (i) => <Pill tone={i.status === 'Partial fill' ? 'plan' : ACTIVE.includes(i.status) ? 'live' : 'neutral'}>{i.status}</Pill> },
        { key: 'held', header: t.headers[3], numeric: true, cell: (i) => String(i.shares_held) },
        {
          key: 'action',
          header: <span className="d-sr">Action</span>,
          action: true,
          cell: (i) => (
            <Button size="sm" onClick={() => openRun(i.run_id)} aria-label={t.inspect + ' ' + i.display_id}>
              {t.inspect}
            </Button>
          ),
        },
      ]}
    />
  );
}

export function Orders() {
  const { accountId, summary, prefs } = useStore();
  const journal = useQuery(accountId, () => api.listOrders({ accountId: accountId! }), summary);
  const readAt = journal.data?.broker_read_at;
  return (
    <>
      <PageHead title={names.orders} lede={t.sub} actions={<RoomLink kind="button">{t.openRoom}</RoomLink>} />
      {readAt && Date.now() - Date.parse(readAt) > 60_000 ? <Notice tone="plan">{t.brokerAsOf(dt(readAt, prefs?.timezone))}</Notice> : null}
      {journal.data && accountId && showExposure(journal.data) ? <ExposureCard journal={journal.data} accountId={accountId} reload={journal.reload} /> : null}
      <Panel title={t.journal} flush>
        <Waiting data={journal.data} error={journal.error} lines={4}>
          {(j) => <OrdersTable journal={j} />}
        </Waiting>
      </Panel>
    </>
  );
}
