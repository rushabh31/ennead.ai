/**
 * Your call (v8 mock `callCard`): the pending decision with the negotiable plan, then the partial-fill warning and the
 * history card. Every money figure is a server string: the selected `PlanPoint` (a draft or the crew's), or before the
 * grid loads the snapshot's crew terms. The vote colours add the point's issues as a UI overlay only
 * (`RunSnapshot.votes` is never changed).
 *
 * `useCallCard(runId)` owns approve, decline, requote, busy, working and the stress limit, so the Room and the Desk
 * (`DeskCallCard`) run one implementation and show the same point and digest.
 */
import { useMemo, useState, type CSSProperties, type ReactNode } from 'react';
import { apiX, withGestureKey } from '../api/client';
import { openLiveReview } from '../components/ReviewDialog';
import { toast } from '../shell/toast';
import { useStore } from '../state/store';
import { money, smoney } from '../ui/format';
import { AGlyph, Icon, Notice } from '../ui/primitives';
import { barOf, minuteLabel, negate, normalize, planAt, ROLE_NAMES, tradeAt, type RoomData, type Trade } from './data';
import { mmss, useCountdown } from './countdown';
import { approve, decline, EXPIRED_TEXT, type Outcome } from './decisions';
import { EVENT } from './events';
import {
  clearDrafts,
  decisionKeyOf,
  refetchPlanOptions,
  setConflict,
  useNegotiation,
  type Negotiation,
  type PlanIssue,
} from './negotiation';
import { setUi, useUi } from './uiState';
import { useRun } from './useRun';

export interface Working {
  leaves: number;
  price: string | null;
}

export interface CallCardProps {
  d: RoomData;
  sh: number;
  t: Trade;
  neg: Negotiation;
  working: Working | null;
  /** the mandate's stress limit (money, server string) */
  stressLimit: string | null;
  busy: boolean;
  /** reads `neg.override` itself; live → openLiveReview(runId) */
  onApprove: () => void;
  onDecline: () => void;
  /** an expired Market decision: ask for fresh terms */
  onRequote?: () => void;
  /** the approve refusals (412 PRECONDITION_FAILED, 422 LOSS_LIMIT / VALIDATION) for the Notice slot, one line each */
  notice?: string[] | null;
  /** the server answered 410 EXPIRED: the expired copy, no handles, approve unavailable */
  expired?: boolean;
}

const STANCE = {
  support: 'var(--green)',
  dissent: 'var(--amber)',
  standby: 'rgba(var(--ink),.3)',
} as const;

/** The terms the card shows: the selected point, or the snapshot's crew terms before the grid loads. */
interface Terms {
  stop: string;
  plannedLoss: string;
  gapPrice: string;
  gapLoss: string;
  r1: string | null;
  /** the rest leg: Target 2, or the trailing exit */
  rest: string | null;
  restKind: 'target2' | 'trailing_exit' | 'none';
  total: string | null;
  label: string | null;
  issues: PlanIssue[];
  blocking: boolean;
}

function termsOf(d: RoomData, neg: Negotiation): Terms | null {
  const p = d.proposal;
  const r = d.review;
  if (!p || !r) return null;
  const P = neg.point;
  if (P)
    return {
      stop: P.stop_trigger,
      plannedLoss: P.planned_loss,
      gapPrice: P.stress_exit_price,
      gapLoss: P.stress_loss,
      r1: P.reward_target1,
      rest: P.rest_kind === 'target2' ? (P.reward_target2 ?? P.reward_rest) : P.reward_rest,
      restKind: P.rest_kind,
      total: P.reward_total,
      label: P.risk_reward_label,
      issues: P.issues,
      blocking: P.blocking,
    };
  const levels = d.plan?.levels ?? [];
  const t1 = levels.find((l) => l.kind === 'target1');
  const t2 = levels.find((l) => l.kind === 'target2');
  return {
    stop: r.stop_trigger,
    plannedLoss: p.planned_loss,
    gapPrice: p.stress_exit_price,
    gapLoss: r.modeled_gap_loss,
    r1: t1?.pnl ?? null,
    rest: t2?.pnl ?? null,
    restKind: t2?.pnl ? 'target2' : 'none',
    total: null,
    label: null,
    issues: [],
    blocking: false,
  };
}

/** The pending card's DOM (v8 `callCard`, pending branch). */
function PendingCard({ d, sh, neg, stressLimit, busy, onApprove, onDecline, onRequote, notice, expired: refused }: CallCardProps) {
  const p = d.proposal!;
  const r = d.review!;
  const T = termsOf(d, neg)!;
  // a Market decision expires on the wall clock: count it down and refuse an approval once it has passed
  const left = useCountdown(d.wall && d.pending ? (d.decisionExpiresAt ?? p.expires_at) : null, d.skewMs);
  const expired = left === 0 || !!refused;
  // a GATE issue repeats an evaluate_gates refusal: it reads in the Notice slot (as the gate message does), not as a
  // crew objection, so it neither adds an issue row nor recolours a vote
  const gateIssue = T.issues.find((x) => x.code === 'GATE');
  const shown = T.issues.filter((x) => x.code !== 'GATE');
  const blockingIssue = shown.find((x) => x.blocking);
  const gate = d.decision?.gate_message ?? (expired ? EXPIRED_TEXT : null);
  const fail = gate ?? gateIssue?.text ?? blockingIssue?.text ?? null;
  const expires = barOf(p.expires_at, d.clock.session_start);
  const crew = neg.options?.crew;
  const drafted = !!neg.draft && !!neg.options;

  // votes: the server stance, then each issue recolours its domain role (UI overlay only)
  const votes: string[] = ROLE_NAMES.map(
    (_, i) => STANCE[(d.votes.find((v) => v.role === i)?.stance ?? 'standby') as keyof typeof STANCE] ?? STANCE.standby,
  );
  shown.forEach((x) => {
    if (x.role >= 0 && x.role < votes.length) votes[x.role] = x.blocking ? 'var(--red)' : 'var(--amber)';
  });
  const support = votes.filter((v) => v === STANCE.support).length;
  const object = votes.filter((v) => v === 'var(--amber)' || v === 'var(--red)').length;
  const standby = votes.filter((v) => v === STANCE.standby).length;

  // the standing objection: the first dissent on the plan in force, raised by the shown bar
  const version = 'v' + (planAt(d, sh)?.revision ?? 1);
  const standing = d.dissents.find((x) => x.bar <= sh && (x.onPlan ?? 'v1') === version);

  const lines = [...(notice ?? []), ...(neg.error ? [neg.error] : [])];
  const disabled = !!fail || T.blocking || busy || expired || neg.draftPending;
  const restText =
    T.rest === null || T.restKind === 'none'
      ? null
      : smoney(T.rest) + (T.restKind === 'target2' ? ' at T2' : ' on the trailing exit');

  return (
    <section className="card callcard" aria-label="Decision for you">
      <div className="pad">
        <div className="actions" style={{ justifyContent: 'space-between' }}>
          <span className="eyebrow" style={{ color: 'var(--violet-t)' }}>
            Your call · Portfolio planner asks
          </span>
          <span className="count">
            <Icon k="clock" />{' '}
            {refused
              ? 'expired'
              : left === null
              ? 'expires ' + minuteLabel(d.clock.session_start, expires)
              : left > 0
                ? 'expires in ' + mmss(left)
                : 'expired'}
          </span>
        </div>
        <div className="terms">
          Buy{' '}
          <em>
            {p.quantity} {p.symbol}
          </em>{' '}
          at up to {money(p.limit_price)}?
        </div>
        <div className="dim" style={{ fontSize: '12.5px' }}>
          {(d.live ? 'Live' : 'Paper') + ' account · ' + r.mandate_name + ' · limit order, day only'}
        </div>
        <div className="quad">
          <div>
            <small>Cash to reserve</small>
            <b>{money(r.cash_reservation)}</b>
          </div>
          <div>
            <small>Stop trigger</small>
            <b>{money(T.stop)}</b>
            {drafted && crew ? <em>crew proposed {money(crew.stop_trigger)}</em> : null}
          </div>
          <div>
            <small>Planned loss</small>
            <b className="neg">{smoney(negate(T.plannedLoss))}</b>
            <em>your limit {money(r.planned_loss_allowance)}</em>
          </div>
          <div>
            <small>If it gaps to {money(T.gapPrice)}</small>
            <b className="neg">{smoney(negate(T.gapLoss))}</b>
            <em>{stressLimit ? 'your limit ' + money(stressLimit) : 'stress limit not loaded'}</em>
          </div>
        </div>
        {T.r1 ? (
          <>
            <div className="eyebrow">{'Risk against reward' + (T.label ? ' · ' + T.label : '')}</div>
            <div
              className="rr"
              role="img"
              aria-label={
                T.total
                  ? `Planned loss ${money(T.plannedLoss)} against ${money(T.total)} if both targets fill`
                  : `Planned loss ${money(T.plannedLoss)} against ${['target 1 ' + money(T.r1), T.rest && 'target 2 ' + money(T.rest)].filter(Boolean).join(' and ')}`
              }
            >
              {/* flex widths are drawing only */}
              <i style={{ flex: Number(T.plannedLoss), background: 'var(--red)' }} />
              <i style={{ flex: Number(T.r1), background: 'var(--green)' }} />
              {restText && T.rest ? <i style={{ flex: Number(T.rest), background: 'var(--green)', opacity: 0.6 }} /> : null}
            </div>
            <div className="row" style={{ padding: 0, border: 0, fontSize: '12px' }}>
              <span className="neg mono">{smoney(negate(T.plannedLoss))}</span>
              <span className="pos mono">{smoney(T.r1) + ' at T1' + (restText ? ' · ' + restText : '')}</span>
            </div>
          </>
        ) : null}
        <div className="eyebrow" style={{ marginTop: 14 }}>
          Where the crew stands
        </div>
        <div className="votes">
          {ROLE_NAMES.map((n, i) => (
            <span key={n} title={n} style={{ '--v': votes[i], display: 'inline-flex' } as CSSProperties}>
              <AGlyph role={i} />
            </span>
          ))}
        </div>
        <div className="dim" style={{ fontSize: '12.5px' }}>
          <b className="pos">{support} support</b> · <b style={{ color: 'var(--amber-t)' }}>{object} object</b>
          {' · ' + standby + ' on standby'}
        </div>
        <div className="issues">
          {standing ? (
            <div className="issue">
              <AGlyph role={standing.role} cls="xs" />
              <span>
                <b>{(ROLE_NAMES[standing.role] ?? 'Agent') + ':'}</b> {standing.summary ?? standing.claim}
              </span>
            </div>
          ) : null}
          {shown.map((x) => (
            <div key={x.code + x.role} className={'issue ' + (x.blocking ? 'block' : '')}>
              <AGlyph role={x.role} cls="xs" />
              <span>
                <b>{(ROLE_NAMES[x.role] ?? 'Agent') + ':'}</b> {x.text}
              </span>
            </div>
          ))}
        </div>
        <div className="draghint">
          {neg.draft ? (
            <>
              <span>You changed the crew’s plan.</span>
              <button type="button" className="btn sm ghost" data-do="planReset" onClick={neg.reset}>
                Reset to the crew’s plan
              </button>
            </>
          ) : (
            <span>
              Negotiate it: drag the <b>Stop</b> or <b>Target 2</b> handle on the chart and watch these numbers and the
              crew’s view update.
            </span>
          )}
        </div>
        {neg.options && !neg.editable && neg.notEditableReason ? (
          <p className="dim" style={{ fontSize: '12px', margin: '6px 0 0' }}>
            {neg.notEditableReason}
          </p>
        ) : null}
        {fail && !blockingIssue ? (
          <div style={{ marginTop: 12 }}>
            <Notice cls="bad">{fail}</Notice>
          </div>
        ) : null}
        {lines.length ? (
          <div style={{ marginTop: 12 }}>
            <Notice cls="bad">
              {lines.map((x, i) => (
                <span key={i} style={{ display: 'block' }}>
                  {x}
                </span>
              ))}
            </Notice>
          </div>
        ) : null}
        <div style={{ display: 'grid', gap: 8, marginTop: 16 }}>
          <button
            type="button"
            className="callbtn yes"
            data-do={d.live ? 'approveReview' : 'approve'}
            data-arg={d.displayId}
            disabled={disabled}
            onClick={onApprove}
          >
            <b>{d.live ? 'Review live order' : 'Approve paper order'}</b>
            <span>
              {d.live ? 'Opens the final terms. Nothing is sent yet.' : 'Sends the limit order to the paper gateway now.'}
            </span>
          </button>
          <button
            type="button"
            className="callbtn no"
            data-do="decline"
            data-arg={d.displayId}
            disabled={busy}
            onClick={onDecline}
          >
            <b>Decline</b>
            <span>Nothing is sent. The {money(d.snap.spend.settled)} of research stays with the run.</span>
          </button>
        </div>
        {expired && onRequote ? (
          <button
            type="button"
            className="btn primary"
            data-do="requote"
            data-arg={d.displayId}
            style={{ marginTop: 12 }}
            disabled={busy}
            onClick={onRequote}
          >
            Get fresh terms
          </button>
        ) : null}
        <p className="dim" style={{ fontSize: '12px', margin: '10px 0 0' }}>
          If this expires, nothing is sent.
        </p>
      </div>
    </section>
  );
}

export function CallCard(props: CallCardProps & { context?: 'room' | 'desk' }): ReactNode {
  const { d, t, working } = props;
  const out: ReactNode[] = [];
  if (d.pending && d.proposal && d.review) out.push(<PendingCard key="ask" {...props} />);
  if (d.status === 'Partial fill' && d.position)
    out.push(
      <section key="partial" className="card" style={{ borderColor: 'rgba(245,181,68,.45)', background: 'var(--amber-bg)' }}>
        <div className="pad">
          <div className="eyebrow" style={{ color: 'var(--amber-t)' }}>
            Position needs attention
          </div>
          <div style={{ fontWeight: 600, margin: '4px 0' }}>
            {d.position.held} shares held · {d.position.confirmed ?? 0} confirmed protected
          </div>
          <p className="muted" style={{ fontSize: '13px', margin: 0 }}>
            The protective stop is awaiting broker confirmation.
            {working && working.leaves > 0
              ? ` ${working.leaves} shares are still working${working.price ? ' at ' + money(working.price) : ''}.`
              : ''}
          </p>
        </div>
      </section>,
    );
  if (!d.pending) {
    const when =
      t.vis.find((e) => e.type === EVENT.approvalGranted || e.type === EVENT.approvalDeclined)?.bar ?? d.decisionBar ?? 10;
    const flat = t.vis.find((e) => e.type === EVENT.flattenPlanned);
    let body: ReactNode;
    if (d.auto)
      body = (
        <>
          <b style={{ color: 'var(--text)' }}>The crew trades on its own under this mandate.</b> Every order is checked against your limits before it is
          sent. You can flatten or pause at any time.
        </>
      );
    else if (d.decision?.status === 'approved')
      body = (
        <>
          <b style={{ color: 'var(--text)' }}>{`You approved the ${d.live ? 'live' : 'paper'} order at ${d.label(when)} ET.`}</b>{' '}
          {flat
            ? `You flattened the position at ${d.label(flat.bar)} ET.`
            : t.t2
              ? `Target 2 filled at ${d.label(t.t2.bar)} ET.`
              : `The crew manages exits under Plan ${t.v2Bar !== null ? 'v2' : 'v1'}.`}
        </>
      );
    else if (d.decision?.status === 'declined' || d.status === 'Declined')
      body = (
        <>
          <b style={{ color: 'var(--text)' }}>{`You declined at ${d.label(when)} ET.`}</b> No order was sent.
        </>
      );
    else body = 'Nothing needs you right now. The crew will raise a hand here when a decision is yours.';
    out.push(
      <section key="history" className="card">
        <div className="pad" style={{ display: 'flex', gap: 12, alignItems: 'flex-start' }}>
          <AGlyph role={-2} />
          <div>
            <div className="eyebrow">{d.auto ? 'Autonomous' : 'Your call'}</div>
            <div className="muted" style={{ fontSize: '13px', marginTop: 3 }}>
              {body}
            </div>
          </div>
        </div>
      </section>,
    );
  }
  return <>{out}</>;
}

const REFETCH = ['runs', 'summary', 'activity', 'orders', 'receipts', 'performance'] as const;

/**
 * The card's state and actions for a RoomData (one implementation for the Room and the Desk). `sh`/`t` default to
 * the run clock; the Room passes its shown bar.
 */
export function useCallCardFor(d: RoomData | undefined): CallCardProps | null {
  const store = useStore();
  const key = useMemo(() => (d ? decisionKeyOf(d) : null), [d]);
  const neg = useNegotiation(d?.runId, key);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<{ id: string; lines: string[] } | null>(null);
  const [expiredId, setExpiredId] = useState<string | null>(null);
  const refetch = () => void store.refetch([...REFETCH]);
  const working: Working | null = useMemo(() => {
    const item = d ? store.orders?.items.find((i) => i.run_id === d.runId) : undefined;
    const order = item?.orders.find((o) => o.kind === 'entry' && o.leaves_qty > 0);
    return order ? { leaves: order.leaves_qty, price: order.limit_price } : null;
  }, [store.orders, d]);
  if (!d) return null;
  const decisionId = d.decision?.decision_id ?? '';
  const stressLimit = store.mandates?.find((m) => m.mandate_id === d.snap.run.mandate_id)?.stress_limit ?? null;

  const after = (out: Outcome) => {
    if (out.ok) {
      clearDrafts(decisionId);
      setNotice(null);
      return;
    }
    if (out.expired) {
      // 410 EXPIRED: nothing was sent; the card says so (gate slot) and the plan can no longer be changed
      setExpiredId(decisionId);
      clearDrafts(decisionId);
      return;
    }
    if (out.conflict) setConflict(decisionId, out.conflict);
    if (out.dropDraft) clearDrafts(decisionId);
    if (out.refetchGrid) refetchPlanOptions(decisionId);
    if (out.violations) setNotice({ id: decisionId, lines: out.violations });
    else if (out.conflict || out.dropDraft) setNotice({ id: decisionId, lines: out.message ? [out.message] : [] });
    else if (out.message) toast(out.message);
  };

  const onApprove = async () => {
    if (d.live) return openLiveReview(d.runId);
    setBusy(true);
    setNotice(null);
    after(await approve(d, refetch, false, neg.override));
    setBusy(false);
  };
  const onDecline = async () => {
    setBusy(true);
    const out = await decline(d, refetch);
    if (out.ok) clearDrafts(decisionId);
    else if (out.message) toast(out.message);
    setBusy(false);
  };
  /** an expired Market decision: the server re-checks on fresh quotes and returns a new decision (new digest, new expiry) */
  const onRequote = async () => {
    setBusy(true);
    try {
      // the fresh terms belong to a NEW Market run (`decision.run_id`), always approval-required: show that run
      const next = await withGestureKey('requote:' + d.runId, (idempotencyKey) => apiX.requoteMarketRun(d.runId, { idempotencyKey }));
      clearDrafts(decisionId);
      setUi({ runId: next.run_id, startedRunId: next.run_id, reload: Date.now() });
      refetch();
      toast('Fresh terms are ready. Review them before the new expiry.');
    } catch (error) {
      toast(error instanceof Error ? error.message : String(error));
    }
    setBusy(false);
  };

  return {
    d,
    sh: d.rank,
    t: tradeAt(d, d.rank),
    neg,
    working,
    stressLimit,
    busy,
    onApprove: () => void onApprove(),
    onDecline: () => void onDecline(),
    onRequote: d.market ? () => void onRequote() : undefined,
    notice: notice && notice.id === decisionId ? notice.lines : null,
    expired: expiredId === decisionId,
  };
}

/** The call card's props for a run, from the shared run feed (`useRun`). */
export function useCallCard(runId: string | undefined): { props: CallCardProps | null; loading: boolean; error?: string } {
  const ui = useUi();
  const { snapshot, error } = useRun(runId, !!runId, ui.reload, { passive: true });
  const d = useMemo(() => (snapshot && snapshot.run.run_id === runId ? normalize(snapshot) : undefined), [snapshot, runId]);
  const props = useCallCardFor(d);
  return { props, loading: !!runId && !d && !error, ...(error ? { error } : {}) };
}

/** The Desk's call card: the same terms and digest as the Room, without drag handles. */
export function DeskCallCard({ runId }: { runId: string }): ReactNode | null {
  const { props } = useCallCard(runId);
  if (!props) return null;
  return <CallCard {...props} context="desk" />;
}
