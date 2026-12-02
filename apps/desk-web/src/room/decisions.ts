/** Approve and decline a proposal, shared by the call card and the live review dialog. Keys make a retry the same request. */
import { api, ApiError, approveKeyOf } from '../api/client';
import { announce } from '../shell/announce';
import { toast } from '../shell/toast';
import { nonce } from '../ui/format';
import type { RoomData } from './data';
import type { PlanOverride, PlanPoint } from './negotiation';
import { retryRead } from './retryRead';
import { setUi } from './uiState';

const keys = new Map<string, string>();
/** one idempotency key per decision and action, until the request succeeds */
const keyOf = (decisionId: string, action: string) => {
  const id = decisionId + ':' + action;
  if (!keys.has(id)) keys.set(id, nonce());
  return keys.get(id)!;
};

/** The terms moved under the decision (409 REQUOTE_REQUIRED): the server requotes it. */
export const needsRequote = (e: unknown): e is ApiError => e instanceof ApiError && e.code === 'REQUOTE_REQUIRED';
/** The decision expired (410 EXPIRED): nothing was sent, and nothing is requoted here (a Market run offers fresh terms). */
export const isExpired = (e: unknown): e is ApiError => e instanceof ApiError && (e.status === 410 || e.code === 'EXPIRED');
export const EXPIRED_TEXT = 'This decision expired. Nothing was sent.';

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** No response (the client reports status 0) or a server error: the request may have been applied. */
export const outcomeUnknown = (e: unknown): boolean => !(e instanceof ApiError) || e.status === 0 || e.status >= 500;

export interface Outcome {
  ok: boolean;
  /** the terms changed: the proposal was requoted and the Room reloads it */
  requoted?: boolean;
  /** 410 EXPIRED: the card shows the expired copy and the handles go */
  expired?: boolean;
  message?: string;
  /** 412 PRECONDITION_FAILED: the fresh point at the same levels (the user approves again) */
  conflict?: PlanPoint;
  /** 422 POLICY_REJECTED (LOSS_LIMIT): one text per violation, shown in the Notice slot */
  violations?: string[];
  /** 422 VALIDATION on the override (off the grid, or the decision is no longer approvable): drop the draft */
  dropDraft?: boolean;
  /** the grid is refetched (an account fact or the plan changed) */
  refetchGrid?: boolean;
}

const violationTexts = (e: ApiError): string[] =>
  e.violations.map((v) => (v as { message?: string; text?: string }).message ?? (v as { text?: string }).text ?? '').filter(Boolean);

/** The plan negotiation's refusals (C §6); null for every other error. */
function planRefusal(error: unknown, override: PlanOverride | null): Outcome | null {
  if (!(error instanceof ApiError)) return null;
  // a stale terms_digest: 412 PRECONDITION_FAILED (rulings §21); branch on the code, not the status
  if (error.code === 'PRECONDITION_FAILED') {
    const current = error.current && typeof error.current === 'object' ? (error.current as PlanPoint) : undefined;
    return { ok: false, message: error.message, conflict: current, refetchGrid: true };
  }
  if (error.status === 422 && error.code === 'POLICY_REJECTED') {
    const list = violationTexts(error);
    return { ok: false, message: error.message, violations: list.length ? list : [error.message], refetchGrid: true };
  }
  if (
    error.status === 422 &&
    error.code === 'VALIDATION' &&
    (error.violations.some((v) => v.field?.startsWith('plan_override')) ||
      (override !== null && /plan can only be changed/i.test(error.message)))
  )
    return { ok: false, message: error.message, dropDraft: true, refetchGrid: true };
  return null;
}

/** `refetch` refreshes the run list, summary and activity */
/**
 * `liveAcknowledged`: the user ticked the live terms in the review dialog. A live approval carries
 * `live_acknowledged: true` (desk-api answers 422 without it); a paper approval sends false.
 */
/**
 * `override`: the selected grid point when the user changed the crew's plan (`plan_override`); null approves the
 * crew's terms. The idempotency key follows the point's digest, so a changed point is a new request.
 */
export async function approve(
  d: RoomData,
  refetch: () => void,
  liveAcknowledged = false,
  override: PlanOverride | null = null,
): Promise<Outcome> {
  const decision = d.decision;
  const p = d.proposal;
  if (!decision || !p) return { ok: false, message: 'There is no proposal to approve.' };
  if (d.live && !liveAcknowledged) return { ok: false, message: 'Acknowledge the live terms first.' };
  const id = decision.decision_id;
  // the Idempotency-Key is the terms: `approve:{terms_digest}` or `approve:crew` (the server scopes it to the
  // decision), so a retry of the same terms is the same request and changed terms are a new one
  const action = approveKeyOf(override);
  try {
    await api.approveDecision(
      { decisionId: id },
      {
        proposal_digest: decision.proposal_digest,
        account_id: p.account_id,
        environment: p.environment,
        expires_at: decision.expires_at,
        // true only after the user ticked the live terms (a live approval without it is a 422); paper sends false
        live_acknowledged: d.live && liveAcknowledged,
        ...(override ? { plan_override: override } : {}),
      },
      { idempotencyKey: action },
    );
  } catch (error) {
    const refused = planRefusal(error, override);
    if (refused) return refused;
    if (isExpired(error)) return { ok: false, expired: true, message: EXPIRED_TEXT };
    if (needsRequote(error)) {
      try {
        await api.requoteDecision({ decisionId: id }, undefined, {
          idempotencyKey: keyOf(id, 'requote'),
        });
        setUi({ reload: Date.now() });
        refetch();
        toast('The terms changed. Review the revised proposal.');
        return { ok: false, requoted: true };
      } catch (inner) {
        return { ok: false, message: message(inner) };
      }
    }
    if (outcomeUnknown(error)) {
      // the request may have landed (no response, or a 5xx): ask before offering a retry
      const latest = await retryRead(() => api.getDecision({ decisionId: id })).catch(() => undefined);
      if (latest && (latest.status === 'approved' || latest.status === 'auto_authorized')) {
        setUi({ reload: Date.now() });
        refetch();
        return { ok: true };
      }
    }
    return { ok: false, message: message(error) };
  }
  setUi({ reload: Date.now() });
  refetch();
  // Exact as is: the reference's own announcement (`approve`, reference line 1117: EC()+' order approved. Entry submitted.'),
  // said when the approval is admitted, as the mock says it before any gateway answer. No deviation row: the copy is the reference's.
  announce((d.live ? 'Live' : 'Paper') + ' order approved. Entry submitted.');
  return { ok: true };
}

export async function decline(d: RoomData, refetch: () => void): Promise<Outcome> {
  const decision = d.decision;
  if (!decision) return { ok: false, message: 'There is no proposal to decline.' };
  const id = decision.decision_id;
  try {
    await api.declineDecision({ decisionId: id }, {}, { idempotencyKey: keyOf(id, 'decline') });
  } catch (error) {
    return { ok: false, message: message(error) };
  }
  keys.delete(id + ':decline');
  setUi({ reload: Date.now() });
  refetch();
  announce('Proposal declined. No order sent.');
  toast('Declined · no order was sent');
  return { ok: true };
}
