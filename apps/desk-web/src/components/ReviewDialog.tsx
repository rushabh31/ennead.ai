/**
 * Owner: C (room live). Mock `approveReview`: the final terms of a live order, with an acknowledgement before it can
 * be approved. The terms are the selected grid point from the shared draft store (a draft or the crew's), and the
 * approval sends that point as `plan_override`. T1 re-validates it against every live gate; Alpaca live has never
 * been exercised against the real service.
 */
import { useEffect, useMemo, useState } from 'react';
import { apiX } from '../api/client';
import { approve } from '../room/decisions';
import { negate, normalize, type RoomData } from '../room/data';
import { closeDialog, openDialog } from '../shell/dialog';
import { toast } from '../shell/toast';
import { useStore } from '../state/store';
import { money, smoney } from '../ui/format';
import { Btn, Empty, Notice, Pill, Row } from '../ui/primitives';
import { useLoad } from '../state/hooks';
import { mmss, useCountdown } from '../room/countdown';
import { retryRead } from '../room/retryRead';
import { clearDrafts, decisionKeyOf, refetchPlanOptions, setConflict, useNegotiation } from '../room/negotiation';

export function openLiveReview(runId: string): void {
  openDialog('Review live order', <ReviewDialog runId={runId} />);
}

export function ReviewDialog({ runId }: { runId: string }) {
  const store = useStore();
  useLoad(['liveAccess']);
  const [d, setD] = useState<RoomData>();
  const [error, setError] = useState<string>();
  const [ack, setAck] = useState(false);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string>();
  /** the server answered 410 EXPIRED */
  const [refusedExpired, setExpired] = useState(false);
  // a Market decision expires on the wall clock: count down, and refuse the approval once it has passed
  const left = useCountdown(d?.wall && d.pending ? (d.decisionExpiresAt ?? d.proposal?.expires_at) : null, d?.skewMs ?? 0);
  const key = useMemo(() => (d ? decisionKeyOf(d) : null), [d]);
  const neg = useNegotiation(runId, key);
  // the terms are read fresh: the approval is bound to the proposal digest and its expiry
  useEffect(() => {
    let alive = true;
    // a 429 or a passing failure is tried again, so one refusal does not strand the dialog
    const failed = (e: unknown) => alive && setError(e instanceof Error ? e.message : String(e));
    retryRead(() => apiX.getRunSnapshot(runId, 'live'), 3, () => alive, failed).then((snapshot) => {
      if (!alive) return;
      setError(undefined);
      setD(normalize(snapshot));
    }, failed);
    return () => {
      alive = false;
    };
  }, [runId]);
  if (!d) return error ? <Notice>{error}</Notice> : <Empty>Loading…</Empty>;
  const { proposal: p, review: r, decision } = d;
  if (!p || !r || !decision) return <Notice>There is no proposal to review.</Notice>;
  const broker = store.liveAccess?.steps.find((s) => s.key === 'broker');
  const brokerName = broker && broker.key === 'broker' ? broker.broker : null;
  const alias = broker && broker.key === 'broker' ? broker.alias : null;
  const expired = left === 0 || refusedExpired;
  const P = neg.point;
  const blocking = P?.issues.find((x) => x.blocking)?.text ?? null;
  const gate = decision.gate_message ?? (expired ? 'This decision expired. Nothing was sent.' : null) ?? blocking;
  const open = decision.status === 'pending_approval';
  // the order's time in force, when the proposal names one (R1-13: never assumed)
  const tif = (p as { time_in_force?: string }).time_in_force;

  const go = async () => {
    setBusy(true);
    setProblem(undefined);
    const id = decision.decision_id;
    const out = await approve(d, () => void store.refetch(['runs', 'summary', 'activity', 'orders']), ack, neg.override);
    if (out.ok) {
      clearDrafts(id);
      closeDialog();
      return;
    }
    if (out.expired) {
      clearDrafts(id);
      setExpired(true);
      setBusy(false);
      return;
    }
    if (out.conflict) setConflict(id, out.conflict);
    if (out.dropDraft) clearDrafts(id);
    if (out.refetchGrid) refetchPlanOptions(id);
    if (out.requoted) closeDialog();
    else setProblem(out.violations ? out.violations.join(' ') : out.message);
    if (out.message && !out.violations && !out.conflict) toast(out.message);
    setBusy(false);
  };

  return (
    <>
      <Pill cl="warn">LIVE · real-money account</Pill>
      <div
        style={{
          font: '600 22px/1.25 var(--font)',
          letterSpacing: '-.02em',
          margin: '12px 0 4px',
        }}
      >
        {`Buy ${p.quantity} ${p.symbol} · limit ${money(p.limit_price)}`}
      </div>
      <div className="dim" style={{ fontSize: '12.5px', marginBottom: 8 }}>
        {[brokerName, alias || 'Live account', r.mandate_name, tif ? tif + ' order' : null, left !== null && left > 0 ? 'expires in ' + mmss(left) : null]
          .filter(Boolean)
          .join(' · ')}
      </div>
      <Row l="Worst permitted entry" r={<span className="mono">{money(p.limit_price)}</span>} />
      <Row l="Cash to reserve" r={<span className="mono">{money(r.cash_reservation)}</span>} />
      <Row
        l="Stop trigger"
        r={
          <>
            <span className="mono">{money(P?.stop_trigger ?? r.stop_trigger)}</span>
            <small>Can fill below the trigger</small>
          </>
        }
      />
      {neg.draft && P?.target2 ? <Row l="Target 2" r={<span className="mono">{money(P.target2)}</span>} /> : null}
      <Row l="Planned loss" r={<span className="mono neg">{smoney(negate(P?.planned_loss ?? p.planned_loss))}</span>} />
      <Row l="Gap-loss scenario" r={<span className="mono neg">{smoney(negate(P?.stress_loss ?? r.modeled_gap_loss))}</span>} />
      <Row l="Estimated model cost" r={<span className="mono">{money(r.expected_model_cost)}</span>} />
      {gate || problem ? <Notice cls="bad">{gate ?? problem}</Notice> : null}
      <label className="check" style={{ marginTop: 12 }}>
        <input type="checkbox" id="liveAck" checked={ack} onChange={(e) => setAck(e.target.checked)} />I have read the
        terms and want this order sent to my live account.
      </label>
      <div className="formactions">
        <button
          type="button"
          className="btn primary lg"
          id="liveApprove"
          data-do="approve"
          data-arg={d.displayId}
          disabled={!ack || busy || !!gate || !open || neg.draftPending}
          onClick={go}
        >
          Approve live order
        </button>
        <Btn label="Not now" action="close" style_="lg" onClick={closeDialog} />
      </div>
      <p className="dim" style={{ fontSize: '12px', margin: '10px 0 0' }}>
        Approving sends a real order to your live broker account.
      </p>
    </>
  );
}
