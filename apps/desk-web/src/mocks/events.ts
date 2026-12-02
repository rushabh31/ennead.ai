/**
 * What the real server stores for a tape row of the mock's story: the event type (contracts/test-vectors/
 * earnings-session.json: each research role's validated output has its own type, the gateway rows are
 * `order.acknowledged` / `fill.booked` / `exit.triggered`, the gates `run.abstained` / `approval.declined`), the payload
 * the Room reads (`exit.triggered` carries `rule`) and the `display` block in the older vocabulary.
 *
 * The transcript rows of the new kinds (Plan, Dissent, Asked, Answered) are projected from these events; the events
 * themselves carry `Decision` / `Observe` displays, or none at all for your own actions and the approval request.
 */
import { EVENT, EXIT_RULE, type EventType } from '../room/events';

/** the supervisor's final-target exit rule (A §4.8: `exit.triggered` with `rule: "final_target"`) */
export const FINAL_TARGET_RULE = 'final_target';

export interface Row {
  role: number;
  kind: string;
  title: string;
}

/** role index -> the event type of that role's output (crates/domain/src/enums.rs `RoleKey::event_type`) */
export const ROLE_EVENT: readonly EventType[] = [
  EVENT.snapshotPinned,
  EVENT.evidenceVerified,
  EVENT.featuresChecked,
  EVENT.payoffEstimated,
  EVENT.strategySelected,
  EVENT.stressTested,
  EVENT.proposalCreated,
  EVENT.positionReviewed,
  EVENT.receiptPublished,
];

export function eventTypeOf(e: Row): EventType {
  switch (e.kind) {
    case 'Asked':
      return EVENT.approvalRequested;
    case 'Answered':
      // the Ennead_8 copy (contracts/test-vectors/room.json#target2_cases.transcript_copy): "You approved", "You declined",
      // "You flattened", "You cancelled"; "You changed the plan" is projected from the approval
      return e.title === 'You approved' || e.title === 'You changed the plan'
        ? EVENT.approvalGranted
        : e.title === 'You declined'
          ? EVENT.approvalDeclined
          : e.title === 'You flattened'
            ? EVENT.flattenPlanned
            : EVENT.orderCancelRequested;
    case 'Order':
      // the Monitor's "Target 2 reached" is an exit order (exit.triggered, rule final_target); the gateway's an acknowledgement
      return e.role === 7 ? EVENT.exitTriggered : EVENT.orderAcknowledged;
    case 'Buy':
    case 'Sell':
      return EVENT.fillBooked;
    case 'Gate':
      return e.title === 'Entry blocked' ? EVENT.runAbstained : e.title === 'Order cancelled' ? EVENT.orderCanceled : EVENT.approvalDeclined;
    case 'Decision':
      if (e.role === 6) return (e.title === 'Cleared to trade' || e.title === 'Authorized under mandate') ? EVENT.approvalGranted : EVENT.proposalCreated;
      if (e.role === 7) return EVENT.exitTriggered; // Target 1 reached, Stop triggered
      return ROLE_EVENT[e.role]!;
    default:
      return ROLE_EVENT[e.role] ?? EVENT.positionReviewed;
  }
}

/** The payload members the Room reads. */
export function payloadOf(e: Row): Record<string, unknown> {
  const type = eventTypeOf(e);
  if (type === EVENT.exitTriggered)
    return { rule: e.title === 'Target 1 reached' ? EXIT_RULE.scaleOut : e.title === 'Target 2 reached' ? FINAL_TARGET_RULE : EXIT_RULE.trailing };
  if (type === EVENT.approvalGranted) return { disposition: e.kind === 'Decision' ? 'auto_authorized' : 'approved' };
  return {};
}

/**
 * The kind of the stored display, in the older vocabulary; null when the event has no display at all (your own actions,
 * the request for approval, an authorization under the mandate).
 */
export function storedKind(e: Row): string | null {
  if (e.kind === 'Asked' || e.kind === 'Answered' || eventTypeOf(e) === EVENT.approvalGranted) return null;
  if (e.kind === 'Plan') return 'Decision';
  if (e.kind === 'Dissent') return 'Observe';
  return e.kind;
}
