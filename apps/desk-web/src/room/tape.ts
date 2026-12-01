/**
 * The Room's view state (mock `tape`): which bar is shown, the candle filter, the open transcript row, the pinned caption,
 * and the local replay of a run whose bars are already known. All of it is local UI state; nothing here is server data.
 * The replay interval is cleared on unmount and whenever replay stops or the speed changes.
 */
import { useCallback, useEffect, useRef, useState } from 'react';

export type Speed = 1 | 2 | 4;
export const nextSpeed = (s: number): Speed => (s === 1 ? 2 : s === 2 ? 4 : 1);

export interface TapeState {
  /** bar being looked at, or null to follow the latest */
  view: number | null;
  filter: number | null;
  open: number | null;
  /** transcript row pinned to the caption */
  cap: number | null;
  mode: 'live' | 'replay';
  replayBar: number;
  /** replay stopped part-way, so "Resume replay" continues it */
  pausedReplay: boolean;
  /** the replay interval is running */
  running: boolean;
}

export const initialTape: TapeState = {
  view: null,
  filter: null,
  open: null,
  cap: null,
  mode: 'live',
  replayBar: 0,
  pausedReplay: false,
  running: false,
};

/** `rank`: the last bar the run has reached; replay stops there. */
export function useTape(rank: number, speed: Speed) {
  const [tape, set] = useState<TapeState>(initialTape);
  const rankRef = useRef(rank);
  rankRef.current = rank;

  useEffect(() => {
    if (!tape.running) return;
    const timer = setInterval(
      () =>
        set((p) => {
          const bar = p.replayBar + 1;
          return bar >= rankRef.current
            ? {
                ...p,
                replayBar: bar,
                mode: 'live',
                running: false,
                pausedReplay: false,
              }
            : { ...p, replayBar: bar };
        }),
      1000 / speed,
    );
    return () => clearInterval(timer);
  }, [tape.running, speed]);

  const patch = useCallback((p: Partial<TapeState>) => set((s) => ({ ...s, ...p })), []);
  return {
    tape,
    patch,
    toggleFilter: (bar: number) => set((s) => ({ ...s, filter: s.filter === bar ? null : bar })),
    toggleOpen: (id: number) => set((s) => ({ ...s, open: s.open === id ? null : id })),
    startReplay: () =>
      set((s) => ({
        ...s,
        view: null,
        cap: null,
        replayBar: s.mode !== 'replay' || !s.pausedReplay ? 0 : s.replayBar,
        mode: 'replay',
        pausedReplay: false,
        running: true,
      })),
    pauseReplay: () => set((s) => ({ ...s, running: false, pausedReplay: s.mode === 'replay' })),
    stopReplay: () => set((s) => ({ ...s, running: false, mode: 'live', pausedReplay: false })),
  };
}
