/** What `useRun` needs to merge a run's snapshot with its event stream. The Room's own derivations are in `./data`. */
import type { Schemas } from '../api/client';

export type Snapshot = Schemas['RunSnapshot'];
export type Envelope = Snapshot['events'][number];

export interface TapeEvent {
  seq: number;
  bar: number;
  role: number;
  kind: string;
  title: string;
  detail: string;
  qty: number;
}

export const isTerminal = (status: string): boolean => ['Closed', 'Declined', 'Abstained'].includes(status);

/** One transcript row: the Ennead vocabulary of the Room's transcript (price kept as the server sends it). */
export interface TapeRow extends TapeEvent {
  event_id: string;
  price: string;
}

/**
 * The rows shown as the transcript, "What the crew just said" and the dissent topic. The server puts every row, the
 * new kinds (Plan, Dissent, Asked, Answered, role -2 = You) included, in `snapshot.transcript`; its stored `events`
 * (and the stream) carry only the rows the older vocabulary had. Rows seen only on the stream still count.
 */
export const tapeRows = (snapshot: Pick<Snapshot, 'events' | 'transcript'>): TapeRow[] => {
  const rows: TapeRow[] = (snapshot.transcript ?? []).map((r) => ({
    seq: r.seq,
    event_id: r.event_id,
    bar: r.bar,
    role: r.role,
    kind: r.kind,
    title: r.title,
    detail: r.detail,
    qty: r.qty,
    price: String(r.price),
  }));
  // one event can have two rows (a decline: "Declined the proposal" and the gateway's "Proposal declined"): the
  // transcript is the truth for every sequence it names
  const named = new Set(rows.map((r) => r.seq));
  for (const e of snapshot.events)
    if (e.tape && e.display && !named.has(e.seq))
      rows.push({ ...e.display, seq: e.seq, event_id: e.event_id, price: String(e.display.price) } as TapeRow);
  return rows.sort((a, b) => a.bar - b.bar || a.seq - b.seq);
};

/** Union by sequence; a snapshot older than the stream never rewinds the run or its clock. */
export function mergeSnapshot(previous: Snapshot | undefined, next: Snapshot): Snapshot {
  if (!previous || previous.run.run_id !== next.run.run_id) return next;
  const bySeq = new Map([...previous.events, ...next.events].map((e) => [e.seq, e]));
  const events = [...bySeq.values()].sort((a, b) => a.seq - b.seq);
  // rows are kept by (sequence, title): one event can carry two rows. The newer snapshot's row wins.
  const rows = new Map([...(previous.transcript ?? []), ...(next.transcript ?? [])].map((r) => [r.seq + '|' + r.title, r]));
  const transcript = [...rows.values()].sort((a, b) => a.seq - b.seq);
  const stale = next.last_seq < previous.last_seq;
  const rewound = stale || (isTerminal(previous.run.status) && !isTerminal(next.run.status));
  return {
    ...next,
    events,
    ...(transcript.length ? { transcript } : {}),
    last_seq: Math.max(previous.last_seq, next.last_seq),
    run: rewound ? previous.run : next.run,
    clock: rewound || next.clock.bar < previous.clock.bar ? previous.clock : next.clock,
  };
}
