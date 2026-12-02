/**
 * The desk slice's data access and display helpers, in one file so a change in the data layer touches
 * one place. Nothing here does money arithmetic: money, prices and quantities stay server strings.
 */
import { useSyncExternalStore } from 'react';
import { apiX, type EquityRange, type Schemas } from '../../api/client';
import type { AccountSummaryX, CandidateX, CrewState, RoomSnapshot } from '../../api/types';
import { copy } from '../../copy';
import { setUi, useUi } from '../../room/uiState';
import { go } from '../../routes';
import { closeDialog } from '../../shell/dialog';
import { toast } from '../../shell/toast';
import { useRefreshOnMove } from '../../state/hooks';
import { useSharedRead } from '../../state/reads';
import { useStore } from '../../state/store';
import { useRun } from '../../room/useRun';
import { tapeRows, type TapeEvent } from '../../room/model';
import { startNewRun } from '../../shell/newRun';
import { resetDeskSelection } from './queue';

type Run = Schemas['Run'];

/* ---------- display helpers ---------- */

/** "18.00" -> "18", "-2.00" -> "-2", "4.50" -> "4.5": a display form of a basis-point string (no arithmetic). */
export const bp = (score: string): string => score.replace(/(\.\d*?)0+$/, '$1').replace(/\.$/, '');

/** Sign of a decimal string, for colour only. Zero is not negative. */
export const isNeg = (d: string): boolean => /^\s*[-−]/.test(d) && !/^\s*[-−+]?0*\.?0*\s*$/.test(d);

/** Same string without its sign. */
export const unsigned = (d: string): string => d.trim().replace(/^[-−+]/, '');

export const AUTHORITY: Record<string, string> = {
  review: 'Review every proposal',
  auto_paper: 'Automatic execution',
  research_only: 'Research only',
};

export const ROLE_NAMES = [
  'Coordinator',
  'News analyst',
  'Technical analyst',
  'Quant researcher',
  'Strategy selector',
  'Challenger',
  'Portfolio planner',
  'Position monitor',
  'Outcome reviewer',
] as const;
export const SHORT_ROLE = ['Coordinator', 'News', 'Technical', 'Quant', 'Selector', 'Challenger', 'Planner', 'Monitor', 'Reviewer'] as const;

/** Who spoke: the gateway (-1), you (-2) or one of the nine roles. */
export const actorName = (role: number, env: 'paper' | 'live'): string =>
  role === -1 ? (env === 'live' ? 'Broker gateway' : 'Paper gateway') : role === -2 ? 'You' : ROLE_NAMES[role]!;

export const STATE_WORD: Record<CrewState, string> = {
  think: 'Thinking',
  tool: 'Using a tool',
  done: 'Done',
  idle: 'On watch',
  queued: 'Queued',
  wait: 'Waiting',
  answer: 'Answered',
};

/** Time of day "HH:MM" and a short date in the workspace zone, from a server timestamp. */
export function zoned(iso: string, timeZone: string) {
  const parts = Object.fromEntries(
    new Intl.DateTimeFormat('en-GB', {
      weekday: 'short',
      day: 'numeric',
      month: 'short',
      hour: '2-digit',
      minute: '2-digit',
      hourCycle: 'h23',
      timeZone,
    })
      .formatToParts(new Date(iso))
      .map((p) => [p.type, p.value]),
  );
  return {
    time: `${parts.hour}:${parts.minute}`,
    date: `${parts.weekday} ${parts.day} ${parts.month}`,
    zone: timeZone === 'America/New_York' ? 'ET' : (timeZone.split('/').pop() ?? timeZone).replace(/_/g, ' '),
  };
}

/* ---------- navigation ---------- */

/** Prototype `openRun`: select the run, close any dialog and show the Agent Room. */
export function openRun(runId: string): void {
  setUi({ runId });
  closeDialog();
  go('room');
}

/** Prototype `newRun` action: the live book needs live access first. */
export function startRun(live: boolean, ready: boolean, exitsOnly = false): void {
  if (live && exitsOnly) {
    closeDialog();
    toast(copy.shell.liveRunLocked);
    return;
  }
  if (live && !ready) {
    closeDialog();
    toast('Live trading is locked. Finish live access setup first.');
    go('golive');
    return;
  }
  startNewRun();
}

/* ---------- opportunities filter (module state, like the mock's `opfilter`) ---------- */

export const FILTERS = ['All', 'Eligible', 'Skipped', 'Watchlist'] as const;
export type Filter = (typeof FILTERS)[number];
let filter: Filter = 'All';
const listeners = new Set<() => void>();
export const useFilter = (): [Filter, (f: Filter) => void] => {
  const current = useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => void listeners.delete(l);
    },
    () => filter,
  );
  return [
    current,
    (f) => {
      filter = f;
      listeners.forEach((l) => l());
    },
  ];
};
export const resetDeskUi = (): void => {
  filter = 'All';
  listeners.forEach((l) => l());
  resetDeskSelection();
};

/* ---------- the run the desk talks about ---------- */

/** The tape events visible at the run clock, oldest first. */
export const knownEvents = (room: RoomSnapshot | undefined): TapeEvent[] =>
  room ? tapeRows(room).filter((e) => e.bar <= room.clock.bar) : [];

/** Symbol of a run's instrument, for the "Open live trade view" button: from the run's shared feed (R5-7). */
export function useRunSymbol(runId: string | null | undefined): string | undefined {
  const { room } = useRun(runId ?? undefined, !!runId, 0, PASSIVE);
  return room ? (room.instrument?.symbol ?? room.run.market_symbol) : undefined;
}
const PASSIVE = { passive: true };

/** "Range breakout v2" for a pair of a candidate (`strategy_version` is "range-breakout@2"). */
export const pairName = (p: CandidateX['pairs'][number]): string => {
  const v = /@(\d+)$/.exec(p.strategy_version)?.[1];
  return v ? `${p.strategy} v${v}` : p.strategy;
};

export type { Run };

/* ---------- equity history ---------- */

/**
 * The settled equity-history contract: `anchor` carries per-point arrays (point i versus the anchor point,
 * server-computed) next to the end-versus-anchor fields. The generated type may not list the arrays yet.
 */
export type EquityView = Omit<Schemas['EquityHistory'], 'anchor'> & {
  anchor?: { index: number; date: string; change: string; change_pct: string; changes: string[]; change_pcts: (string | null)[] };
};

/** "Nov 20" from a calendar date (YYYY-MM-DD); display only. */
export const dateLabel = (isoDate: string): string =>
  new Date(isoDate + 'T00:00:00Z').toLocaleDateString('en-US', { month: 'short', day: '2-digit', timeZone: 'UTC' });

/**
 * Equity history of the current book. With `anchor`, the server also says how the latest value compares
 * with that point (`anchor.change`, `anchor.change_pct`); the page never subtracts. Pass `null` to skip the read. Refreshes when the account moves.
 */
export function useEquity(range: EquityRange, anchor: number | null): { data?: EquityView; error?: string } {
  const { accountId, summary } = useStore();
  // one shared read per account, range and anchor: the desk and the performance screen share it (R5-7)
  const read = useSharedRead<EquityView>(
    accountId && anchor !== null ? `equity:${accountId}:${range}:${anchor}` : undefined,
    () => apiX.getEquityHistory(accountId!, range, anchor!) as Promise<EquityView>,
  );
  useRefreshOnMove(summary?.watermark, read.reload);
  const d = read.data;
  return { data: d && d.range === range && (d.anchor?.index ?? -1) === anchor ? d : undefined, error: read.error };
}


/* ---------- equity axis (integer cents, no float money) ---------- */

/** Integer cents of a decimal string ("2,050.5" or "-3.10"), truncating beyond the cent. */
export function centsOf(d: string): bigint {
  const m = /^\s*([-−+]?)(\d*)(?:\.(\d*))?\s*$/.exec(d.replace(/,/g, ''));
  if (!m) throw new Error('not a decimal: ' + d);
  const whole = BigInt(m[2] || '0') * 100n + BigInt(((m[3] ?? '') + '00').slice(0, 2));
  return m[1] === '-' || m[1] === '−' ? -whole : whole;
}

const floorDiv = (a: bigint, b: bigint): bigint => (a >= 0n ? a / b : -((-a + b - 1n) / b));
const ceilDiv = (a: bigint, b: bigint): bigint => -floorDiv(-a, b);

/** `q` hundredths as "x.yy" (q may be negative). */
const hundredths = (q: bigint): string => {
  const neg = q < 0n;
  const a = neg ? -q : q;
  return (neg ? '-' : '') + (a / 100n).toString() + '.' + (a % 100n).toString().padStart(2, '0');
};

/**
 * The mock's equity axis: bounds on $250 steps around the points and four ticks labelled in thousands with two
 * decimals ("2.08k"), all in integer cents. `min`/`max` are dollars as numbers for pixel geometry only.
 */
export function equityAxis(points: readonly string[]): { min: number; max: number; labels: string[]; tickValues: number[] } {
  const cents = points.map(centsOf);
  const lo = cents.reduce((a, b) => (b < a ? b : a));
  const hi = cents.reduce((a, b) => (b > a ? b : a));
  const STEP = 25_000n;
  const minC = floorDiv(lo, STEP) * STEP;
  const maxC = ceilDiv(hi, STEP) * STEP;
  const labels: string[] = [];
  const tickValues: number[] = [];
  for (let k = 0n; k < 4n; k++) {
    // tick k = minC + (maxC - minC) * k / 3 cents; in thousands of dollars to 2 dp, i.e. units of 1000 cents, half up
    const num = 3n * minC + (maxC - minC) * k;
    const den = 3n * 1000n;
    const q = num >= 0n ? (2n * num + den) / (2n * den) : -((-2n * num + den) / (2n * den));
    labels.push(hundredths(q) + 'k');
    tickValues.push(Number(num) / 300); // dollars, pixel geometry only
  }
  return { min: Number(minC) / 100, max: Number(maxC) / 100, labels, tickValues };
}
