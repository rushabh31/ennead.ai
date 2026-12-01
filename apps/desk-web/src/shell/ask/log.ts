/**
 * Ask the desk: the thread (mock `askLog`, last 12 entries). An external store, so it survives closing the dialog and
 * changing route. Cleared on reload (module memory), on sign-out and with a UI reset; a book switch keeps it, since
 * answers are snapshots, as in the mock.
 */
import { useSyncExternalStore } from 'react';
import { onResetUi } from '../../room/uiState';
import type { AskAnswer } from './answer';

export type AskEntry = { id: number; q: string } | { id: number; a: AskAnswer };

export const ASK_LOG_MAX = 12;

let entries: readonly AskEntry[] = [];
let nextId = 0;
const listeners = new Set<() => void>();

const publish = (next: readonly AskEntry[]) => {
  entries = next;
  listeners.forEach((l) => l());
};

export function pushAsk(entry: { q: string } | { a: AskAnswer }): void {
  publish([...entries, { id: ++nextId, ...entry } as AskEntry].slice(-ASK_LOG_MAX));
}

export function resetAskLog(): void {
  if (entries.length) publish([]);
}

export const getAskLog = (): readonly AskEntry[] => entries;

const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => void listeners.delete(l);
};

export const useAskLog = (): readonly AskEntry[] => useSyncExternalStore(subscribe, getAskLog);

// a UI reset (sign-out, workspace reset) clears the thread too
onResetUi(resetAskLog);
