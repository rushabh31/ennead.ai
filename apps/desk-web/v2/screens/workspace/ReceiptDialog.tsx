/** The trade receipt dialog (port of src/components/ReceiptDialog.tsx). Exported for other screens. */
import { useState } from 'react';
import { api, type ApiError, type Schemas } from '../../../src/api/client';
import { copy } from '../../../src/copy';
import { download, openRun, useQuery } from '../../../src/screens/f1/shared';
import { toast } from '../../../src/shell/toast';
import { Actions, Button, Dialog, Money, Notice, Pill, Row, Skeleton } from '../../design/primitives';
import { RTable } from './common';

type Receipt = Schemas['receipt.v1'];
const t = copy.receipt;

/** A cost is shown as a deduction: the sign is display, the figure is the server's. */
const cost = (d: string | undefined) => (d === undefined ? undefined : '-' + d.replace(/^-/, ''));

function Trade({ r }: { r: Receipt }) {
  const fills = r.fills ?? [];
  return (
    <>
      <div className="w-receipt-net">
        <Money value={r.net_contribution} signed />
      </div>
      <p className="w-sub">{t.net}</p>
      <div style={{ marginTop: 'var(--s-3)' }}>
        <Row l={t.basis} r={<Money value={r.entry_basis} />} />
        <Row l={t.proceeds} r={<Money value={r.exit_proceeds} />} />
        <Row l={t.gross} r={<Money value={r.gross_realized} signed />} />
        <Row l={t.fees} r={<Money value={cost(r.broker_fees)} signed />} />
        <Row l={t.cash} r={<Money value={r.broker_cash_change} signed />} />
        <Row l={t.llm} r={<Money value={cost(r.llm_total)} signed />} />
        <Row l={t.other} r={<Money value={cost(r.other_allocated)} signed />} />
      </div>
      {fills.length ? (
        <div style={{ marginTop: 'var(--s-4)' }}>
          <RTable
            label={t.headers.join(' · ')}
            rowKey={(f) => f.execution_id}
            rows={fills}
            columns={[
              { key: 'side', header: t.headers[0], lead: true, cell: (f) => (f.side.toLowerCase() === 'buy' ? t.buy : t.sell) },
              { key: 'qty', header: t.headers[1], numeric: true, cell: (f) => String(f.quantity) },
              { key: 'price', header: t.headers[2], numeric: true, cell: (f) => <Money value={f.price} /> },
            ]}
          />
        </div>
      ) : null}
    </>
  );
}

/** Pure view: loading, error and the three receipt kinds. */
export function ReceiptBody({ receipt, error, runId, onExport, onTrace, exporting }: {
  receipt: Receipt | undefined;
  error?: string;
  runId: string;
  onExport: () => void;
  onTrace: () => void;
  exporting?: boolean;
}) {
  if (!receipt) return error ? <Notice tone="loss">{error}</Notice> : <Skeleton lines={5} />;
  return (
    <>
      <div className="w-inline" style={{ marginBottom: 'var(--s-4)' }}>
        <Pill tone="plan">{t.paper}</Pill>
        {receipt.status === 'provisional' ? <Pill title="Costs or allocations may still change">Provisional</Pill> : null}
      </div>
      {receipt.receipt_kind === 'trade' ? <Trade r={receipt} /> : <p>{receipt.reason || t.declined}</p>}
      {receipt.simulation_label ? <p className="w-sub" style={{ marginTop: 'var(--s-3)' }}>{receipt.simulation_label}</p> : null}
      <Actions>
        <Button busy={exporting} onClick={onExport}>
          {t.export}
        </Button>
        <Button kind="primary" onClick={onTrace}>
          {t.trace}
        </Button>
      </Actions>
    </>
  );
}

export function ReceiptDialog({ runId, tradeId, onClose }: { runId: string | undefined; tradeId?: string | null; onClose: () => void }) {
  const key = runId ? (tradeId ?? runId) : undefined;
  const receipt = useQuery(key, () => (tradeId ? api.getTradeReceipt({ tradeId }) : api.getRunReceipt({ runId: runId! })));
  const [exporting, setExporting] = useState(false);
  const data = receipt.data;
  const status = data?.receipt_kind === 'trade' ? 'Closed' : data?.receipt_kind === 'declined' ? 'Declined' : 'Abstained';
  const title = data ? data.display_id + ' · ' + status : t.title;

  const exportJson = async () => {
    if (!runId || !data) return;
    setExporting(true);
    try {
      download(await api.exportRunReceipt({ runId }), t.filename(data.display_id));
    } catch (error) {
      toast((error as ApiError).message);
    }
    setExporting(false);
  };

  return (
    <Dialog open={!!runId} title={title} onClose={onClose}>
      {runId ? (
        <ReceiptBody receipt={data} error={receipt.error} runId={runId} exporting={exporting} onExport={exportJson} onTrace={() => openRun(runId)} />
      ) : null}
    </Dialog>
  );
}
