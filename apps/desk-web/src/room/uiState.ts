/**
 * Screen state that outlives a screen (the mock's `runId`, `agent`, `range`, `previewTests`). The Agent Room's own view
 * state (shown bar, filter, open row, speed, replay) is local to `src/room/tape.ts` and is not kept here.
 */
import { useSyncExternalStore } from 'react';
import type { Schemas } from '../api/client';

export type Range = '1W' | '1M' | '3M';
/** the Agent Room's view switch (mock `roomView`); `team` is labelled Crew */
export type RoomView = 'live' | 'story' | 'team' | 'evidence';

export interface UiState {
  /** selected run; null follows the newest */
  runId: string | null;
  /** a run started here that the run list may not contain yet */
  startedRunId: string | null;
  /** bumped to make the Agent Room reload its snapshot */
  reload: number;
  agent: number;
  traceRole: number;
  range: Range;
  /** the Agent Room view (mock `roomView`), kept out of storage like the mock */
  roomView: RoomView;
  /** the Crew view's selected role (mock `teamSel`); null shows every agent */
  crewSel: number | null;
}

const initial: UiState = {
  runId: null,
  startedRunId: null,
  reload: 0,
  agent: 1,
  traceRole: 1,
  range: '1M',
  roomView: 'live',
  crewSel: null,
};

let state = initial;
const listeners = new Set<() => void>();

/** Drafts that passed the fixture check, by role index (prototype `previewTests`). */
export const previewTests = new Map<number, { signature: string; digest: string }>();
/** Last run status shown per run, to announce each change once. */
export const seenStatus = new Map<string, string>();

export function setUi(patch: Partial<UiState>): void {
  state = { ...state, ...patch };
  listeners.forEach((l) => l());
}

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => void listeners.delete(listener);
};

export const useUi = (): UiState => useSyncExternalStore(subscribe, () => state);

/** Switch the Agent Room view (mock `roomView` click; Ask's `askTeam` passes `crewSel: 5`). */
export function setRoomView(v: RoomView, o?: { crewSel?: number | null }): void {
  setUi(o && 'crewSel' in o ? { roomView: v, crewSel: o.crewSel ?? null } : { roomView: v });
}

const runNumber = (displayId: string) => Number(displayId.replace(/\D/g, ''));

/**
 * The run the Agent Room shows (mock `currentRun`): the selected one when it is known (listed, or just started
 * here), otherwise the newest by display number. B's Desk and E's Ask read the same choice.
 */
export function selectRunId(runs: Schemas['Run'][] | undefined, ui: UiState): string | undefined {
  const wanted = ui.runId;
  const list = runs ?? [];
  if (wanted !== null && (wanted === ui.startedRunId || list.some((r) => r.run_id === wanted))) return wanted;
  return [...list].sort((a, b) => runNumber(b.display_id) - runNumber(a.display_id))[0]?.run_id;
}

const resetHooks = new Set<() => void>();
/** module state that a UI reset also clears (the plan draft store registers here) */
export const onResetUi = (hook: () => void): void => void resetHooks.add(hook);

export function resetUi(): void {
  resetHooks.forEach((h) => h());
  previewTests.clear();
  seenStatus.clear();
  setUi(initial);
}
