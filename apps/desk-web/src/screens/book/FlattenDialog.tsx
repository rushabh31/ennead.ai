/**
 * Reference `flattenReview` / `flattenGo` (mock lines 952-953), opened from the order journal.
 * The plan (shares, estimated price, session) is the server's `previewFlatten`; nothing is computed here.
 */
import { useEffect, useState } from 'react';
import { showReceipt } from '../../components/ReceiptDialog';
import { announce } from '../../shell/announce';
import { closeDialog, openDialog, setDialogTitle } from '../../shell/dialog';
import { useStore } from '../../state/store';
import { toast } from '../../shell/toast';
import { moneyStr } from '../../ui/format';
import { Btn, EnvPill, Empty, Notice, Row } from '../../ui/primitives';
import type { FlattenPlanX, OrderJournalItemX } from '../../api/types';
import { api, attempt } from './data';
import { apiX } from '../../api/client';
import { copy } from '../../copy';


/** `summary.market_session` as the review prints it. */
const SESSIONS: Record<string, string> = { regular: 'Regular · open', closed: 'Market closed', synthetic: 'Synthetic session' };

/** What a cancelled order is, by the plan's kind (an older server sends none: it was always the working entry). */
const LEAF: Record<string, string> = {
  entry: 'Working entry to cancel',
  exit: 'Working exit to cancel',
  protective: 'Protective stop to cancel',
  flatten: 'Working flatten to cancel',
  '': 'Order to cancel (could not be read)',
};

/** The symbol of a plan line: the candidate of the same instrument, else the part of the id after its venue prefix. */
export const lineSymbol = (instrumentId: string, candidates: readonly { instrument_id: string; sym: string }[] | undefined): string =>
  candidates?.find((c) => c.instrument_id === instrumentId)?.sym ?? (instrumentId.includes(':') ? instrumentId.split(':').pop()! : instrumentId);

function Flatten({ accountId, item }: { accountId: string; item: OrderJournalItemX }) {
  const { candidates, mode } = useStore();
  const [plan, setPlan] = useState<FlattenPlanX>();
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    let alive = true;
    api.previewFlatten({ accountId }).then(
      (p) => alive && setPlan(p),
      (e: Error) => alive && setError(e.message),
    );
    return () => void (alive = false);
  }, [accountId]);

  const many = (plan?.lines.length ?? 0) > 1;
  // the plan is account-wide: with more than one position it is no longer "the KITE position"
  useEffect(() => {
    if (many) setDialogTitle('Flatten all positions');
  }, [many]);

  if (error) return <Notice>{error}</Notice>;
  if (!plan) return <Empty>Loading…</Empty>;

  const planned = plan.market_session;
  const session = planned ? (SESSIONS[planned] ?? planned) : undefined;
  const go = async () => {
    setBusy(true);
    let admitted: FlattenPlanX | undefined;
    const ok = await attempt(async () => {
      admitted = await api.executeFlatten({ accountId }, { plan_digest: plan.plan_digest, reason: 'Confirmed from Positions & orders' });
    });
    setBusy(false);
    if (!ok) return;
    closeDialog();
    // the desk accepted the request; the broker has not answered yet, so nothing here says the position is flat
    const cancelled = admitted?.cancels?.length ?? 0;
    announce('Flatten requested');
    toast(
      'Flatten requested.' +
        (cancelled ? ` ${cancelled} working order${cancelled === 1 ? ' is' : 's are'} being cancelled.` : '') +
        ' The broker acknowledgement and the fill follow.',
    );
    // the receipt exists only once the run is Closed: open it when the run already is
    try {
      const run = await api.getRun({ runId: item.run_id, environment: mode });
      if (run.status === 'Closed') showReceipt(item.run_id, undefined, { displayId: item.display_id, status: 'Closed' });
    } catch {
      // not readable now: the receipts screen shows it once the run closes
    }
  };
  return (
    <>
      <EnvPill x="account" />
      <p className="muted" style={{ fontSize: 14 }}>
        Sell every held share at market on the next candle. This is different from pausing new entries or cancelling one order.
      </p>
      {plan.lines.map((l) => (
        <Row
          key={l.instrument_id}
          l={many ? 'Shares to sell · ' + lineSymbol(l.instrument_id, candidates?.items) : 'Shares to sell'}
          r={<span className="mono">{l.sell_qty}</span>}
        />
      ))}
      {(plan.cancel_leaves ?? []).map((leaf) => (
        <Row key={leaf.intent_id} l={LEAF[leaf.kind ?? 'entry'] ?? LEAF['']!} r={<span className="mono">{leaf.leaves_qty + ' shares'}</span>} />
      ))}
      {plan.estimated_price ? (
        <Row
          l="Estimated price"
          r={
            <>
              <span className="mono">{'≈ ' + moneyStr(plan.estimated_price)}</span>
              <small>Market order · may fill worse</small>
            </>
          }
        />
      ) : null}
      {session ? <Row l="Market session" r={session} /> : null}
      {plan.blocked_reasons.map((reason) => (
        <Notice key={reason} cls="warn">
          {reason}
        </Notice>
      ))}
      <Notice>The desk accepts the request first. The broker acknowledgement and the fill arrive as separate events.</Notice>
      <div className="formactions">
        <Btn label="Flatten now" action="flattenGo" style_="danger" arg={item.display_id} disabled={busy || plan.blocked_reasons.length > 0} onClick={go} />
        <Btn label="Keep position" action="close" onClick={closeDialog} />
      </div>
    </>
  );
}

/**
 * Opens the flatten review for a run's journal row. The caller's row may be a cached read from before the last fill
 * (store reads that follow run events are coalesced): when the row is missing, holds nothing, or disagrees with the
 * run's held shares (`held`, when the caller knows it), the journal is read once, fresh, before deciding. Nothing
 * held then: "Nothing to flatten."
 */
export async function openFlatten(accountId: string, item: OrderJournalItemX | { run_id: string }, held?: number): Promise<void> {
  let row: OrderJournalItemX | undefined = 'instrument' in item ? item : undefined;
  if (!row || !row.shares_held || (held !== undefined && row.shares_held !== held)) {
    try {
      const journal = await apiX.listOrders(accountId);
      row = journal.items.find((i) => i.run_id === item.run_id) ?? row;
    } catch {
      // the read failed: if the caller knows shares are held, saying "Nothing to flatten." would be wrong
      if (!row?.shares_held && held !== undefined && held > 0) return void toast(copy.common.requestFailed);
    }
  }
  if (!row?.shares_held) return void toast('Nothing to flatten.');
  openDialog('Flatten ' + row.instrument + ' position', <Flatten accountId={accountId} item={row} />);
}
