/** Reference `showReceipt` (mock line 745): the closed-trade receipt and the declined / abstained one. */
import { useEffect, useRef, useState } from 'react';
import { type Schemas } from '../api/client';
import { openRunStream } from '../api/sse';
import { EVENT } from '../room/events';
import { retryRead } from '../room/retryRead';
import { useStore } from '../state/store';
import { trackStream } from '../state/streams';
import { api, attempt, download, etClock, m, minus, openRun, signOf, sm } from '../screens/book/data';
import { openDialog } from '../shell/dialog';
import { EnvPill, Btn, Empty, Notice, Pill, Row, Table } from '../ui/primitives';
import { EXPLORATION_LABEL } from '../room/RunHead';

type Receipt = Schemas['receipt.v1'];

const DECLINED = 'You declined the proposal. No order was submitted and no cash was reserved.';
const FINAL_LATER = 'Final figures arrive when pending fees and model charges are booked.';
const ignore = () => {};

/** Rulings §20: a receipt whose pending broker fee or model invoice is not booked yet (receipt.v1 `status`). */
export const isProvisional = (status: string | undefined): boolean => status === 'provisional';
/** The pill beside a provisional receipt's status pill (the dialog, the receipt archive, the order journal). */
export const ProvisionalPill = () => <span className="pill warn">Provisional</span>;

/** The dialog's line saying when a provisional receipt's figures become final. Nothing for a final receipt. */
function FinalLater({ r }: { r: Receipt }) {
  if (!isProvisional(r.status)) return null;
  return (
    <p className="muted" style={{ fontSize: 13, margin: '0 0 6px' }}>
      {FINAL_LATER}
    </p>
  );
}

function Actions({ runId, displayId }: { runId: string; displayId: string }) {
  // the book being read: a live run's receipt is not found in the paper book (the server answers 404)
  const { mode: environment } = useStore();
  const exportJson = async () => {
    let body: unknown;
    const ok = await attempt(async () => {
      body = await api.exportRunReceipt({ runId, environment });
    });
    if (ok) download(body, displayId + '-receipt.json');
  };
  return (
    <div className="formactions">
      <Btn label="Export JSON" action="exportReceipt" arg={displayId} onClick={exportJson} />
      <Btn label="Inspect trace" action="openRun" arg={displayId} onClick={() => openRun(runId)} />
    </div>
  );
}

/** Receipt labels of Market runs (desk-api `simulation_label`): shown as they are, never the fixture's "Paper receipt". */
export const MARKET_RECEIPT_LABELS = [
  'Paper receipt · Alpaca paper execution · Real market data',
  'Live receipt · Alpaca live execution · Real money',
  'Live receipt · No order was submitted',
];
/** The receipt's book pill: a Market run's receipt names its execution and data, a fixture keeps the reference pill. */
function ReceiptPill({ r }: { r: Receipt }) {
  if (!MARKET_RECEIPT_LABELS.includes(r.simulation_label)) return <EnvPill x="receipt" />;
  return <span className={'pill ' + (r.simulation_label.startsWith('Live') ? 'warn' : 'teal')}>{r.simulation_label}</span>;
}

/** Finding edge 7 (X-1): an exploration run's receipt is never presented as edge or profit. */
function LanePill({ r }: { r: Receipt }) {
  return r.lane === 'exploration' ? <span className="pill warn">{EXPLORATION_LABEL}</span> : null;
}

/** "2026-12-01": a fill's New York session date, matching etClock's zone. */
const ET_DATE = new Intl.DateTimeFormat('en-CA', { timeZone: 'America/New_York' });

/** Overnight-paper design 11: " · 2 sessions held (2026-12-01 to 2026-12-03)"; the dates are the server's, as sent. */
const heldText = (o: NonNullable<Receipt['overnight']>) =>
  ' · ' + o.sessions_held + ' sessions held (' + o.entry_date + ' to ' + (o.exit_date ?? 'open') + ')';

function Closed({ r, runId }: { r: Receipt; runId: string }) {
  const fills = r.fills ?? [];
  const o = r.overnight;
  return (
    <>
      <ReceiptPill r={r} />
      <LanePill r={r} />
      {isProvisional(r.status) ? <ProvisionalPill /> : null}
      <Pill>{r.unique_executions + ' unique fills' + (o ? heldText(o) : '')}</Pill>
      <Pill>{r.open_quantity + ' shares held'}</Pill>
      <FinalLater r={r} />
      <div className="receipt-tot">
        <div>
          <small>Broker cash change</small>
          <b className={signOf(r.broker_cash_change)}>{sm(r.broker_cash_change)}</b>
        </div>
        <div>
          <small>Net trade contribution</small>
          <b className={signOf(r.net_contribution)}>{sm(r.net_contribution)}</b>
        </div>
      </div>
      <p className="muted" style={{ fontSize: 13, margin: '0 0 6px' }}>
        {'Gross gain ' +
          sm(r.gross_realized) +
          ' − broker fees ' +
          m(r.broker_fees) +
          ' = broker cash ' +
          sm(r.broker_cash_change) +
          '. Subtract ' +
          m(r.llm_total) +
          ' of model spend' +
          // a Market receipt has no allocation pools: no other-allocated amount, and none is invented
          (r.other_allocated ? ' and ' + m(r.other_allocated) + ' of other allocated costs' : '') +
          ' to reach ' +
          sm(r.net_contribution) +
          '.' +
          (r.allocation_note ? ' ' + r.allocation_note : '')}
      </p>
      <Row l="Entry basis" r={m(r.entry_basis)} />
      <Row l="Exit proceeds" r={m(r.exit_proceeds)} />
      <Row l="Gross realized gain" r={sm(r.gross_realized)} />
      <Row l="Broker fees" r={minus(m(r.broker_fees))} />
      <Row l="Broker cash change" r={sm(r.broker_cash_change)} />
      <Row l="Model costs · direct + shared" r={minus(m(r.llm_total))} />
      {r.other_allocated ? (
        <Row l="Other allocated costs" r={minus(m(r.other_allocated))} />
      ) : r.allocation_note ? (
        <Row l="Allocated costs" r={r.allocation_note} />
      ) : null}
      <div style={{ marginTop: 12 }} className="card">
        <Table
          headers={['Time', 'Fill', 'Shares', 'Price']}
          numCols={[2, 3]}
          rowKeys={fills.map((f) => f.execution_id)}
          rows={fills.map((f) => [
            // an overnight receipt spans sessions: its fill times carry the date
            (o ? ET_DATE.format(new Date(f.venue_time)) + ' ' : '') + etClock(f.venue_time),
            f.side.toLowerCase() === 'buy' ? 'Buy' : 'Sell',
            <span className="mono">{f.quantity}</span>,
            <span className="mono">{m(f.price)}</span>,
          ])}
        />
      </div>
      <Actions runId={runId} displayId={r.display_id} />
    </>
  );
}

function Kept({ r, runId }: { r: Receipt; runId: string }) {
  return (
    <>
      <ReceiptPill r={r} />
      <LanePill r={r} />
      {isProvisional(r.status) ? <ProvisionalPill /> : null}
      <FinalLater r={r} />
      <p>{r.reason || DECLINED}</p>
      <Row l="Shares ordered" r="0" />
      <Row l="Research cost kept with the run" r={m(r.llm_total)} />
      <Actions runId={runId} displayId={r.display_id} />
    </>
  );
}

/** bounded re-reads after a stream `end` while the receipt is still provisional */
export const END_REREADS_MS = [1_000, 3_000, 8_000];

export function ReceiptDialog({ runId, tradeId }: { runId: string; tradeId?: string }) {
  const store = useStore();
  const environment = store.mode;
  const [state, setState] = useState<{ data?: Receipt; error?: string }>({});
  // bumped when the receipt has a new revision: read it again (the figures on screen stay until the new ones arrive)
  const [revision, setRevision] = useState(0);
  const reread = () => setRevision((n) => n + 1);
  /** a read is on its way: it brings the newest revision, so a second signal does not start another */
  const reading = useRef(false);
  useEffect(() => {
    let alive = true;
    reading.current = true;
    // a 429 or a passing failure is tried again (room/retryRead.ts), so one refusal does not strand the dialog
    const failed = (e: Error) => alive && setState((s) => (s.data ? s : { error: e.message }));
    retryRead(() => (tradeId ? api.getTradeReceipt({ tradeId, environment }) : api.getRunReceipt({ runId, environment })), 3, () => alive, (e) => failed(e as Error))
      .then((data) => alive && setState({ data }), failed)
      .finally(() => alive && (reading.current = false));
    return () => void (alive = false);
  }, [runId, tradeId, revision, environment]);
  const provisional = isProvisional(state.data?.status);

  // the run's event stream: while the receipt is provisional the dialog listens for `receipt.published` (one event per
  // revision, its payload names the revision) and reads the receipt again when a newer revision than the one shown is
  // published. Its own stream, not the Room's feed: that one closes once the run is complete (the outcome review),
  // while a pending fee or model invoice can be booked later. From seq 0, so a revision published between the receipt
  // read and the stream opening is not missed; a final receipt closes it (no polling).
  const shownRevision = useRef(0);
  shownRevision.current = state.data?.revision ?? 0;
  const stillProvisional = useRef(false);
  stillProvisional.current = provisional;
  useEffect(() => {
    if (!provisional) return;
    // the re-reads after the stream ends are cancelled with the dialog (they would spend read budget for nothing)
    const rereads: ReturnType<typeof setTimeout>[] = [];
    const stop = trackStream(
      openRunStream(
        runId,
        0,
        {
          onEvent: (event) => {
            const e = event as { type?: string; payload?: { revision?: unknown } };
            if (e.type !== EVENT.receiptPublished) return;
            const published = Number(e.payload?.revision);
            if (Number.isInteger(published) && published <= shownRevision.current) return;
            reread();
          },
          onClock: ignore,
          onRun: ignore,
          onConnection: ignore,
          onReset: ignore,
          // the stream ended while the receipt is still provisional: read it again a few times, with growing waits
          onEnd: () => {
            for (const wait of END_REREADS_MS) rereads.push(setTimeout(() => stillProvisional.current && reread(), wait));
          },
        },
        environment,
      ),
    );
    return () => {
      rereads.forEach(clearTimeout);
      stop();
    };
  }, [provisional, runId, environment]);

  // the store invalidates the receipts of the book (the stream, a write): read this one again; and a re-read archive
  // row that disagrees with what is shown (a provisional receipt turned final) does the same
  const invalidated = !!store.refreshing?.receipts;
  const wasInvalidated = useRef(invalidated);
  useEffect(() => {
    const rose = invalidated && !wasInvalidated.current;
    wasInvalidated.current = invalidated;
    if (rose) reread();
  }, [invalidated]);
  const row = invalidated ? undefined : store.receipts?.find((x) => x.run_id === runId);
  const rowStamp = row ? row.receipt_status + '|' + (row.net_contribution ?? '') + '|' + (row.broker_cash_change ?? '') : undefined;
  const seenRow = useRef(rowStamp);
  useEffect(() => {
    const before = seenRow.current;
    seenRow.current = rowStamp;
    if (rowStamp === undefined || before === undefined || before === rowStamp || !state.data || reading.current) return;
    const shown = state.data;
    const disagrees =
      row!.receipt_status !== shown.status ||
      (row!.net_contribution !== null && row!.net_contribution !== shown.net_contribution) ||
      (row!.broker_cash_change !== null && row!.broker_cash_change !== shown.broker_cash_change);
    if (disagrees) reread();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rowStamp]);
  const { data, error } = state;
  // a run opened from elsewhere only knows its title once the receipt is read
  useEffect(() => {
    const heading = document.querySelector('#dialogTitle');
    if (data && heading && !heading.textContent) {
      heading.textContent = data.display_id + ' · ' + (data.receipt_kind === 'trade' ? 'Closed' : data.receipt_kind === 'declined' ? 'Declined' : 'Abstained');
    }
  }, [data]);
  if (error) return <Notice>{error}</Notice>;
  if (!data) return <Empty>Loading…</Empty>;
  return data.receipt_kind === 'trade' ? <Closed r={data} runId={runId} /> : <Kept r={data} runId={runId} />;
}

/**
 * Opens the receipt of a run. A row of the archive passes its `display_id` and `status` so the title is
 * the mock's "R-1042 · Closed" from the first paint; `tradeId` reads the closed trade's receipt.
 */
export function showReceipt(runId: string, tradeId?: string | null, title?: { displayId: string; status: string }): void {
  openDialog(title ? title.displayId + ' · ' + title.status : '', <ReceiptDialog key={runId} runId={runId} tradeId={tradeId ?? undefined} />);
}
