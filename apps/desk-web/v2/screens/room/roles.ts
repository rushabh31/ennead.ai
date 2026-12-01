/** Agent lanes and board rows from the run's role states and trace events. */
import type { Schemas } from '../../../src/api/client';
import { actor, type Snapshot, type TapeEvent } from '../../../src/room/model';
import { clockAt } from '../../../src/ui/format';
import { laneOf, type Lane } from './geometry';
import type { Levels, Position } from './plan';

export type BoardStatus = 'scheduled' | 'boarding' | 'in-flight' | 'departed' | 'delayed' | 'diverted' | 'cancelled';
type RoleState = Schemas['RoleState'];

export interface RoleView {
  /** role index; -1 is the paper gateway, -2 is the user */
  index: number;
  name: string;
  status: BoardStatus;
  /** the status word shown, when it differs from the status */
  word?: string;
  time: string;
  /** bar used to order the board; 99 when nothing is scheduled */
  sortBar: number;
  detail: string;
  lane: Lane;
}

/** Server role states, which the mock and the contract spell differently, mapped to a board status. */
export function statusOf(role: Pick<RoleState, 'index' | 'phase' | 'swimlane_state'>, expired: boolean): { status: BoardStatus; word?: string } {
  const state = String(role.swimlane_state ?? '').toLowerCase();
  const phase = String(role.phase ?? '').toLowerCase();
  if (role.index === 6 && expired) return { status: 'cancelled', word: 'Expired' };
  if (phase === 'skipped') return { status: 'cancelled', word: 'Skipped' };
  if (state === 'expired') return { status: 'cancelled', word: 'Expired' };
  if (state === 'blocked') return { status: 'delayed' };
  if (state === 'complete' || phase === 'complete') return { status: 'departed' };
  if (['reading', 'evaluating', 'monitoring'].includes(state) || phase === 'monitoring') return { status: 'in-flight' };
  return { status: 'scheduled' };
}

export const WORD: Record<BoardStatus, string> = {
  scheduled: 'Scheduled',
  boarding: 'Boarding',
  'in-flight': 'In flight',
  departed: 'Departed',
  delayed: 'Delayed',
  diverted: 'Diverted',
  cancelled: 'Cancelled',
};

export function rolesView(snapshot: Snapshot, events: readonly TapeEvent[], end: number, levels: Levels, position: Position): RoleView[] {
  const known = events.filter((e) => e.bar <= end);
  const expired = snapshot.decision?.status === 'expired';
  const lastBuy = [...events].reverse().find((e) => e.kind === 'Buy' && e.bar <= end)?.bar ?? null;
  const entryDone = levels.quantity !== null && position.bought >= levels.quantity;
  const scheduledFor = (index: number): number | null => {
    if (index === 7) return entryDone && lastBuy !== null && levels.reviewAfter !== null ? lastBuy + levels.reviewAfter : null;
    if (index === 8) return levels.timeBar;
    return null;
  };
  const view = (index: number, name: string, base: { status: BoardStatus; word?: string }, detail: string, state: string): RoleView => {
    const doneBars = known.filter((e) => e.role === index).map((e) => e.bar);
    const lane = laneOf({ doneBars, state, end, startBar: index === 7 ? lastBuy : null, scheduled: scheduledFor(index) });
    const time = lane.done.at(-1) ?? lane.next ?? null;
    return { index, name, ...base, time: time === null ? '—' : clockAt(time), sortBar: time ?? 99, detail, lane };
  };

  const rows = snapshot.role_states.map((r) => view(r.index, r.name, statusOf(r, expired), r.phase === 'Complete' || r.swimlane_state === 'complete' ? r.one_line : r.duty, String(r.swimlane_state ?? '')));

  const gatewayBars = known.filter((e) => e.role < 0);
  if (gatewayBars.length) {
    const live = ['Accepted', 'Partial fill', 'Exiting'].includes(snapshot.run.status);
    const last = gatewayBars.at(-1)!;
    rows.push(view(-1, actor(-1), { status: live ? 'in-flight' : 'departed' }, last.title, live ? 'monitoring' : 'complete'));
  }
  if (snapshot.waiting_for === 'Your approval') {
    const bar = levels.decidedBar ?? end;
    rows.push({
      index: -2,
      name: 'Your approval',
      status: 'boarding',
      word: 'Awaiting you',
      time: clockAt(bar),
      sortBar: bar,
      detail: 'Approve, decline or requote the entry.',
      lane: { done: [], working: null, next: null },
    });
  }
  return rows.sort((a, b) => a.sortBar - b.sortBar || a.index - b.index);
}

/** Lanes in role order, with the gateway after the planner. */
export const laneOrder = (rows: readonly RoleView[]): RoleView[] =>
  rows.filter((r) => r.index !== -2).sort((a, b) => (a.index === -1 ? 6.5 : a.index) - (b.index === -1 ? 6.5 : b.index));
