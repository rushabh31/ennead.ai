/**
 * The Paper / Live book switch (reference mock: `S.env`).
 *
 * This module holds the switch position so the shell and primitives can read it without the store.
 * `BookBridge` (mounted inside `StoreProvider`) keeps it in step with the data layer: the store's
 * book follows the switch, and `liveArmed` follows the server's `live_ready`. Until the server says
 * otherwise `liveArmed` is false, so the live book shows as locked. Nothing here enables trading:
 * the server decides that on every request.
 */
import { useSyncExternalStore } from 'react';

export type Env = 'paper' | 'live';

export interface Book {
  env: Env;
  setEnv: (env: Env) => void;
  liveArmed: boolean;
}

/** The switch position survives a reload of the tab (the reference persists it); a new tab starts on paper. */
const KEY = 'ennead-book';
const stored = (): Env => {
  try {
    return globalThis.sessionStorage?.getItem(KEY) === 'live' ? 'live' : 'paper';
  } catch {
    return 'paper';
  }
};
const remember = (value: Env): void => {
  try {
    globalThis.sessionStorage?.setItem(KEY, value);
  } catch {
    /* storage unavailable: the switch just does not persist */
  }
};

let env: Env = stored();
const listeners = new Set<() => void>();

export const getEnv = (): Env => env;

function apply(next: Env, persist: boolean): void {
  if ((next !== 'paper' && next !== 'live') || next === env) return;
  env = next;
  if (persist) remember(next);
  listeners.forEach((l) => l());
}

/** The user's choice: shown now and kept for the tab. */
export const setEnv = (next: Env): void => apply(next, true);
/** Back to what the tab remembers (paper when nothing is) without writing anything: an unmount or a remount. */
export const restoreBook = (): void => apply(stored(), false);
/** A position that is not remembered (a test). */
export const setEnvQuiet = (next: Env): void => apply(next, false);

export const resetBook = (): void => {
  setEnvQuiet('paper');
  try {
    globalThis.sessionStorage?.removeItem(KEY);
  } catch {
    /* ignore */
  }
  setLiveArmed(false);
};

const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => void listeners.delete(l);
};

let liveArmed = false;
export const getLiveArmed = (): boolean => liveArmed;

/** Set from the server's `live_ready` by `BookBridge`; never from user input. */
export function setLiveArmed(next: boolean): void {
  if (next === liveArmed) return;
  liveArmed = next;
  listeners.forEach((l) => l());
}

export function useBook(): Book {
  const current = useSyncExternalStore(subscribe, getEnv, getEnv);
  const armed = useSyncExternalStore(subscribe, getLiveArmed, getLiveArmed);
  return { env: current, setEnv, liveArmed: armed };
}
