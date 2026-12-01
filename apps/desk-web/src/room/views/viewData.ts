/**
 * Pure readers of the server data the Story, Crew and Evidence views show, plus `useRunEvidence` over
 * `GET /v1/runs/{runId}/evidence`. No money, price or quantity arithmetic; the only client filtering is `bar <= sh`.
 */
import { useEffect, useRef, useState } from 'react';
import { api } from '../../api/client';
import type { Ev, RoomData } from '../data';
import { EV_SECTIONS, type CrewState } from './copy';
import type { EvidenceCard, Handoff, RunEvidence, Thought } from './types';

/** The thoughts visible at bar `sh` (server order). The server applies every cut; the UI only filters by bar. */
export const thoughtsAt = (d: RoomData, sh: number): Thought[] => (d.snap.thoughts ?? []).filter((t) => t.bar <= sh);

/** The handoffs visible at bar `sh` (server order). */
export const handoffsAt = (d: RoomData, sh: number): Handoff[] => (d.snap.handoffs ?? []).filter((h) => h.bar <= sh);

const CREW_STATES = new Set<string>(['think', 'tool', 'wait', 'answer', 'done', 'idle', 'queued']) as Set<CrewState>;

/**
 * A role's state at bar `sh`: the reference's `stOf` over the server's lanes (fixture runs), else the server's
 * `crew[role].state` (Market runs send no lanes).
 */
export function crewStateAt(d: RoomData, role: number, sh: number): CrewState {
  if (d.lanes.length) {
    const l = d.lanes.find((x) => x.role === role);
    if (!l) return 'queued';
    const f = l.segs[0];
    if (!f || f.start > sh) return 'queued';
    let s: CrewState = sh >= l.done ? 'done' : 'idle';
    l.segs.forEach((g) => {
      if (sh >= g.start && sh < g.end) s = g.kind;
    });
    return s;
  }
  const c = (d.snap.crew ?? []).find((x) => x.role === role);
  return c && CREW_STATES.has(c.state) ? c.state : 'queued';
}

/** The roles inside a non-wait lane segment at `sh` (the reference's `thinkCard` busy set), in lane order. */
export function busyRolesAt(d: RoomData, sh: number): number[] {
  if (d.lanes.length)
    return d.lanes.filter((l) => l.segs.some((g) => sh >= g.start && sh < g.end && g.kind !== 'wait')).map((l) => l.role);
  return (d.snap.crew ?? []).filter((c) => c.state === 'think' || c.state === 'tool' || c.state === 'answer').map((c) => c.role);
}

/** The phase a bar falls in: the last started phase starting at or before it, else the first phase. */
export function phaseAt(d: RoomData, bar: number): string {
  const ph = d.phases.filter((p) => p.started);
  let n = ph[0]?.name ?? d.phases[0]?.name ?? '';
  for (const p of ph) if (bar >= p.start) n = p.name;
  return n;
}

/** Cards by the trace event they support, built by inverting each card's `event_seqs` (one card can sit under many rows). */
export function cardsBySeq(cards: readonly EvidenceCard[]): Map<number, EvidenceCard[]> {
  const m = new Map<number, EvidenceCard[]>();
  for (const c of cards)
    for (const s of c.event_seqs ?? []) {
      const list = m.get(s);
      if (list) {
        if (!list.includes(c)) list.push(c);
      } else m.set(s, [c]);
    }
  return m;
}

/** The cards behind one transcript row. */
export const cardsFor = (cards: readonly EvidenceCard[], e: Pick<Ev, 'seq'>): EvidenceCard[] =>
  cards.filter((c) => (c.event_seqs ?? []).includes(e.seq));

export interface EvSectionGroup {
  key: string;
  title: string;
  sub: string;
  items: EvidenceCard[];
}

/** Cards grouped by section in the fixed order, server order kept within a section. Unknown sections are not shown. */
export function evidenceSections(cards: readonly EvidenceCard[], sym: string): EvSectionGroup[] {
  return EV_SECTIONS(sym).map(([key, title, sub]) => ({ key, title, sub, items: cards.filter((c) => c.section === key) }));
}

// ---- useRunEvidence ---------------------------------------------------------------------------------------------

export interface EvidenceState {
  cards: EvidenceCard[];
  /** `RunEvidence.run_source` of the last answer, null before one */
  runSource: RunEvidence['run_source'] | null;
  loading: boolean;
  error: unknown;
}

export interface UseRunEvidenceOptions {
  /** false: no request, empty cards (default true) */
  enabled?: boolean;
  /** the snapshot's `last_seq`: a change (any run SSE event) refetches */
  seq?: number | null;
  /** the run's book (404 for a run of the other book) */
  environment?: 'paper' | 'live';
}

type EvidenceParams = { runId: string; bar?: number; environment?: 'paper' | 'live' };
type EvidenceCall = (params: EvidenceParams, body?: undefined, opts?: { signal?: AbortSignal }) => Promise<RunEvidence>;

/** `getRunEvidence` through the generated client, looked up per call (tests replace it). */
function evidenceCall(): EvidenceCall | null {
  const f = (api as unknown as Record<string, unknown>).getRunEvidence;
  return typeof f === 'function' ? (f as EvidenceCall) : null;
}

const NONE: EvidenceCard[] = [];
const IDLE: EvidenceState = { cards: NONE, runSource: null, loading: false, error: null };

/**
 * The run's evidence cards. `bar` is omitted while following the clock (the server answers for the visible bar) and
 * given while a view replays. Keyed and cancelled by `(runId, bar, seq)`; a stale response is dropped.
 */
export function useRunEvidence(runId: string | null | undefined, bar?: number | null, opts: UseRunEvidenceOptions = {}): EvidenceState {
  const enabled = opts.enabled ?? true;
  const seq = opts.seq ?? null;
  const env = opts.environment;
  const key = enabled && runId ? runId + '|' + (bar ?? '') + '|' + (seq ?? '') + '|' + (env ?? '') : null;
  const [state, setState] = useState<{ key: string | null; value: EvidenceState }>({ key: null, value: IDLE });
  const latest = useRef<string | null>(null);
  latest.current = key;

  useEffect(() => {
    if (!key || !runId) return;
    const call = evidenceCall();
    if (!call) {
      setState({ key, value: IDLE });
      return;
    }
    const ctl = new AbortController();
    setState((s) => ({ key, value: { ...s.value, loading: true, error: null } }));
    const params: EvidenceParams = { runId };
    if (bar != null) params.bar = bar;
    if (env) params.environment = env;
    call(params, undefined, { signal: ctl.signal }).then(
      (res) => {
        if (ctl.signal.aborted || latest.current !== key) return;
        setState({ key, value: { cards: res?.cards ?? NONE, runSource: res?.run_source ?? null, loading: false, error: null } });
      },
      (error: unknown) => {
        if (ctl.signal.aborted || latest.current !== key) return;
        setState({ key, value: { cards: NONE, runSource: null, loading: false, error } });
      },
    );
    return () => ctl.abort();
    // `key` folds runId, bar, seq and the book
  }, [key]);

  if (!key) return IDLE;
  // another run's cards are never shown while this run's first answer is on its way
  if (state.key !== key && !(state.key ?? '').startsWith(runId + '|')) return { cards: NONE, runSource: null, loading: true, error: null };
  return state.value;
}
