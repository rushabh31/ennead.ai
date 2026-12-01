/**
 * The flight plan, derived only from real data: the decision's proposal (exit policy, stop, limit,
 * quantity), the review terms, and fills from events. Nothing here is invented: a level the backend
 * did not publish stays null and the view says so.
 */
import type { Schemas } from '../../../src/api/client';
import { isTerminal, type Snapshot, type TapeEvent } from '../../../src/room/model';
import { formatUsd } from '../../design/primitives';
import { parseDec } from './dec';

type Proposal = Schemas['proposal.v1'];
export type FillEvent = TapeEvent & { price: string };

export type LineForm = 'solid' | 'dashed' | 'ghost' | 'struck' | 'none';

/** Plan state as line form: solid active, dashed awaiting approval, ghost superseded, struck cancelled. */
export function lineForm(status: string | null | undefined): LineForm {
  switch (status) {
    case 'pending_approval':
      return 'dashed';
    case 'approved':
    case 'auto_authorized':
      return 'solid';
    case 'superseded':
    case 'expired':
      return 'ghost';
    case 'declined':
    case 'rejected':
      return 'struck';
    default:
      return 'none';
  }
}

export const FORM_WORD: Record<LineForm, string> = {
  solid: 'Active',
  dashed: 'Awaiting approval',
  ghost: 'Superseded',
  struck: 'Cancelled',
  none: 'No plan filed',
};

/** The plan word once the trade is over: a solid route that was flown has arrived. */
export const formWord = (form: LineForm, closed: boolean): string => (closed && form === 'solid' ? 'Arrived' : FORM_WORD[form]);

export const isProposal = (value: unknown): value is Proposal =>
  !!value && typeof value === 'object' && 'exit_policy' in value && 'quantity' in value;

export interface Levels {
  form: LineForm;
  stop: string | null;
  limit: string | null;
  quantity: number | null;
  target: string | null;
  targetQty: number | null;
  trail: string | null;
  /** the time limit as a bar index */
  timeBar: number | null;
  /** review after the entry is fully filled, in bars */
  reviewAfter: number | null;
  decidedBar: number | null;
  strategy: string | null;
  scoreBp: string | null;
  runnerUp: { strategy: string; instrument: string; score: string } | null;
  digest: string | null;
  plannedLoss: string | null;
  stressLoss: string | null;
  stressExit: string | null;
}

const minutes = (a: string, b: string) => Math.round((Date.parse(a) - Date.parse(b)) / 60_000);

export function levelsOf(snapshot: Snapshot): Levels {
  const decision = snapshot.decision;
  const proposal = isProposal(decision?.proposal) ? decision!.proposal : null;
  const policy = proposal?.exit_policy;
  return {
    form: lineForm(decision?.status),
    stop: policy?.protective_stop.trigger ?? proposal?.stop_trigger ?? decision?.review.stop_trigger ?? null,
    limit: proposal?.limit_price ?? null,
    quantity: proposal?.quantity ?? null,
    target: policy?.scale_out.trigger_close_gte ?? null,
    targetQty: policy?.scale_out.quantity ?? null,
    trail: policy?.trailing_exit.trigger_close_lte ?? null,
    timeBar: policy?.time_stop_bar ?? null,
    reviewAfter: policy?.review_after_entry_bars ?? null,
    decidedBar: proposal ? minutes(proposal.decided_at, snapshot.clock.session_start) : null,
    strategy: proposal?.strategy_version ?? null,
    scoreBp: proposal?.score_bp ?? null,
    runnerUp: proposal?.runner_up
      ? { strategy: proposal.runner_up.strategy_version, instrument: proposal.runner_up.instrument_id, score: proposal.runner_up.score_bp }
      : null,
    digest: decision?.proposal_digest ?? null,
    plannedLoss: proposal?.planned_loss ?? null,
    stressLoss: proposal?.stress_loss ?? null,
    stressExit: proposal?.stress_exit_price ?? null,
  };
}

export const fillsOf = (events: readonly TapeEvent[]): FillEvent[] =>
  (events as FillEvent[]).filter((e) => (e.kind === 'Buy' || e.kind === 'Sell') && e.qty !== 0 && parseDec(e.price) !== null);

export interface Position {
  held: number;
  bought: number;
  sold: number;
}

/** Share counts from fill events (quantities, not money). */
export function positionAt(fills: readonly FillEvent[], bar: number): Position {
  let bought = 0;
  let sold = 0;
  for (const f of fills) {
    if (f.bar > bar) continue;
    if (f.qty > 0) bought += f.qty;
    else sold -= f.qty;
  }
  return { held: bought - sold, bought, sold };
}

/** A price as dollars, for display. */
export const usd = (v: string): string => formatUsd(v);

export interface Terms {
  /** the plan levels as plain terms; no dollar results are computed in the browser */
  schedule: string[];
  /** the diversion as the server stated it */
  stop: string | null;
  plannedLoss: string | null;
  stress: { exit: string; loss: string } | null;
}

export function termsOf(levels: Levels): Terms {
  const schedule: string[] = [];
  if (levels.target && levels.targetQty !== null) schedule.push(`Sell ${levels.targetQty} at ${usd(levels.target)}`);
  if (levels.trail) schedule.push(`The rest exits on a close under ${usd(levels.trail)}, or at the time limit`);
  return {
    schedule,
    stop: levels.stop ? usd(levels.stop) : null,
    plannedLoss: levels.plannedLoss,
    stress: levels.stressExit && levels.stressLoss ? { exit: levels.stressExit, loss: levels.stressLoss } : null,
  };
}

export type Phase = 'research' | 'approval' | 'entering' | 'open' | 'exiting' | 'closed' | 'declined' | 'abstained';

export function phaseOf(snapshot: Snapshot): Phase {
  switch (snapshot.run.status) {
    case 'Review ready':
      return 'approval';
    case 'Accepted':
    case 'Partial fill':
      return 'entering';
    case 'Open':
      return 'open';
    case 'Exiting':
      return 'exiting';
    case 'Closed':
      return 'closed';
    case 'Declined':
      return 'declined';
    case 'Abstained':
      return 'abstained';
    default:
      return 'research';
  }
}

/** The next waypoint for the status strip, from the plan and the position. */
export function nextWaypoint(phase: Phase, levels: Levels, position: Position): string {
  switch (phase) {
    case 'research':
      return 'Entry proposal';
    case 'approval':
      return 'Your approval';
    case 'entering':
      return levels.limit ? `${usd(levels.limit)} entry fill` : 'Entry fill';
    case 'open':
      if (levels.target && (levels.targetQty === null || position.sold < levels.targetQty)) return `${usd(levels.target)} target`;
      if (levels.trail && position.sold > 0) return `${usd(levels.trail)} trail`;
      return 'Position review';
    case 'exiting':
      return 'Exit fill';
    case 'closed':
      return 'Arrived';
    case 'declined':
      return 'Declined';
    case 'abstained':
      return 'No entry';
  }
}

export const finished = (snapshot: Snapshot) => isTerminal(snapshot.run.status);
