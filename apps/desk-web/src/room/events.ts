/**
 * The event types the Room reads, in one place. Each is a value of the contract's event-envelope enum (a typo fails
 * the type check), and each is one the real server sends: contracts/test-vectors/earnings-session.json names the type
 * of every tape row (role -> type in crates/domain/src/enums.rs, gateway templates in `gateway_tape_templates`).
 *
 * There is no event for a plan revision: v2 is known from `plan.revisions[]` / `plan_by_bar[]`, never from the tape.
 */
import type { Schemas } from '../api/client';

export type EventType = Schemas['event-envelope.v1']['type'];

export const EVENT = {
  // the research roles, one event type each (the role's validated output)
  snapshotPinned: 'snapshot.pinned',
  evidenceVerified: 'evidence.verified',
  featuresChecked: 'features.checked',
  payoffEstimated: 'payoff.estimated',
  strategySelected: 'strategy.selected',
  /** the Challenger's event: its objection is the dissent */
  stressTested: 'stress.tested',
  /** the Portfolio planner's event: the plan v1 row */
  proposalCreated: 'proposal.created',
  positionReviewed: 'position.reviewed',
  receiptPublished: 'receipt.published',
  // your call
  approvalRequested: 'approval.requested',
  approvalGranted: 'approval.granted',
  approvalDeclined: 'approval.declined',
  // the gateway
  orderAcknowledged: 'order.acknowledged',
  orderCancelRequested: 'order.cancel_requested',
  orderCanceled: 'order.canceled',
  fillBooked: 'fill.booked',
  /** payload.rule: scale_out | trailing | time_stop | final_target */
  exitTriggered: 'exit.triggered',
  flattenPlanned: 'flatten.planned',
  /** the gate that stopped a run before any proposal */
  runAbstained: 'run.abstained',
} as const satisfies Record<string, EventType>;

/** `payload.rule` of an `exit.triggered` event (the server's rule names) */
export const EXIT_RULE = { scaleOut: 'scale_out', trailing: 'trailing', timeStop: 'time_stop', finalTarget: 'final_target', sessionClose: 'session_close', stopBreached: 'stop_breached', agentExit: 'agent_exit' } as const;

export const ruleOf = (envelope: { payload?: unknown } | undefined): string | null => {
  const rule = (envelope?.payload as { rule?: unknown } | undefined)?.rule;
  return typeof rule === 'string' ? rule : null;
};
