/** Test data of slice D: the seeded KITE run from the Ennead mock server, plus hand-made thoughts, handoffs and cards. */
import { normalize, type RoomData } from '../../../room/data';
import type { EvidenceCard, Handoff, Thought } from '../../../room/views/types';
import { firstRun, snapshotOf, useEnnead } from '../../data/helpers';

/** Snapshot fields the mock does not serve yet; loose on purpose so a test can send a malformed value. */
interface SnapshotViewExtras {
  thoughts?: Thought[] | null;
  handoffs?: Handoff[] | null;
  crew?: { role: number; state: string }[];
}

/** The seeded run of a book, normalised. */
export async function seededRoom(env: 'paper' | 'live' = 'paper'): Promise<RoomData> {
  useEnnead();
  const run = await firstRun(env);
  return normalize(await snapshotOf(run.run_id, env));
}

/** The same RoomData with snapshot extras (thoughts, handoffs, crew) the mock does not serve yet. */
export function withExtras(d: RoomData, x: SnapshotViewExtras): RoomData {
  return { ...d, snap: { ...d.snap, ...x } as RoomData['snap'] };
}

export const thought = (seq: number, bar: number, role: number, text: string, extra: Partial<Thought> = {}): Thought => ({
  seq,
  bar,
  role,
  text,
  origin: 'fixture',
  untrusted: false,
  ...extra,
});

export const handoff = (from: number, to: number, bar: number, label: string, detail = '', tension = false): Handoff => ({
  seq: bar * 10 + from + 2,
  bar,
  from,
  to,
  label,
  detail,
  tension,
  event_id: '00000000-0000-4000-8000-0000000000' + String(bar).padStart(2, '0'),
});

let n = 0;
export const card = (x: Partial<EvidenceCard> = {}): EvidenceCard => {
  n += 1;
  return {
    number: n,
    ref: 'E-' + n + '@1',
    section: 'why',
    type: 'News',
    role: 1,
    bar: 3,
    event_seqs: [],
    seen_at_label: '10:03:10',
    title: 'Card ' + n,
    body: 'Body ' + n,
    source_label: 'Desk',
    verification: 'computed',
    facts: [['Kind', 'Calculation']],
    untrusted: false,
    syndicated_of: null,
    correction_of: null,
    ...x,
  };
};
