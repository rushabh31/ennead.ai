/** Shared pieces of the workspace screens: loading/error wrapper, responsive table, status maps. */
import { useEffect, useRef, useState, type ReactNode } from 'react';
import type { Schemas } from '../../../src/api/client';
import { copy } from '../../../src/copy';
import { setUi } from '../../../src/room/uiState';
import { Empty, Label, Notice, Skeleton, type BoardStatus } from '../../design/primitives';
import './workspace.css';

/** Skeleton while loading, a problem notice on error, else the data. */
export function Waiting<T>({
  data,
  error,
  lines = 3,
  children,
}: {
  data: T | undefined;
  error?: string;
  lines?: number;
  children: (data: T) => ReactNode;
}) {
  if (data !== undefined) return <>{children(data)}</>;
  if (error) return <Notice tone="loss">{error}</Notice>;
  return (
    <div className="w-pad">
      <Skeleton lines={lines} />
    </div>
  );
}

/** Same, with `Empty` text for an empty list. */
export function EmptyNote({ children }: { children: ReactNode }) {
  return <Empty>{children}</Empty>;
}

export interface Col<T> {
  key: string;
  header: ReactNode;
  cell: (row: T) => ReactNode;
  numeric?: boolean;
  /** Phone: the first line of the stacked row. */
  lead?: boolean;
  /** Phone: pinned to the right of the first line (e.g. status). */
  end?: boolean;
  /** Phone: full-width action row. */
  action?: boolean;
  /** Phone label (defaults to the header text if it is a string). */
  label?: string;
}

/** A table on desktop; stacked, labelled rows on a phone. */
export function RTable<T>({ label, columns, rows, rowKey }: { label: string; columns: Col<T>[]; rows: T[]; rowKey: (r: T) => string }) {
  return (
    <div style={{ overflowX: 'auto' }}>
      <table className="w-rt" aria-label={label}>
        <thead>
          <tr>
            {columns.map((c) => (
              <th key={c.key} scope="col" className={c.numeric ? 'num' : undefined}>
                <Label>{c.header}</Label>
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((r) => (
            <tr key={rowKey(r)}>
              {columns.map((c) => (
                <td
                  key={c.key}
                  className={c.numeric ? 'num' : undefined}
                  data-label={c.lead || c.end || c.action ? '' : (c.label ?? (typeof c.header === 'string' ? c.header : ''))}
                  data-lead={c.lead || undefined}
                  data-end={c.end || undefined}
                  data-action={c.action || undefined}
                >
                  {c.cell(r)}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** A link to the Agent Room that first selects a run (the old `openRun`, as a real anchor). */
export function RoomLink({ runId, children, kind = 'link' }: { runId?: string; children: ReactNode; kind?: 'link' | 'button' }) {
  return (
    <a
      className={kind === 'button' ? 'd-btn' : 'w-link'}
      data-kind={kind === 'button' ? 'secondary' : undefined}
      href="#room"
      onClick={() => runId && setUi({ runId })}
    >
      {children}
    </a>
  );
}

/** Measures an element's width so SVG text is never stretched. */
export function useWidth<E extends HTMLElement>(fallback = 640) {
  const ref = useRef<E>(null);
  const [width, setWidth] = useState(fallback);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const read = () => setWidth(Math.max(240, Math.round(el.getBoundingClientRect().width)));
    read();
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(read);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return [ref, width] as const;
}

type RunStatus = Schemas['RunStatus'];

/**
 * Run status -> board word. The server's own status always stays visible next to it.
 * Researching and the live order states are in flight; Review ready waits for the user.
 */
export const RUN_BOARD: Record<RunStatus, { status: BoardStatus; word: string }> = {
  Researching: { status: 'in-flight', word: 'In flight' },
  'Review ready': { status: 'boarding', word: 'Boarding' },
  Accepted: { status: 'in-flight', word: 'In flight' },
  'Partial fill': { status: 'delayed', word: 'Delayed' },
  Open: { status: 'in-flight', word: 'In flight' },
  Exiting: { status: 'in-flight', word: 'In flight' },
  Closed: { status: 'departed', word: 'Departed' },
  Declined: { status: 'cancelled', word: 'Cancelled' },
  Abstained: { status: 'cancelled', word: 'Cancelled' },
};

export const ROLE_PHASE: Record<Schemas['RoleState']['phase'], BoardStatus> = {
  Complete: 'departed',
  Monitoring: 'in-flight',
  Waiting: 'scheduled',
  Skipped: 'cancelled',
};

export const isActive = (s: RunStatus) => !['Closed', 'Declined', 'Abstained'].includes(s);

export const runNumber = (r: Schemas['Run']) => Number(r.display_id.replace(/\D/g, ''));

/** Newest run first. */
export const newestFirst = (runs: Schemas['Run'][]) => [...runs].sort((a, b) => runNumber(b) - runNumber(a));

export const timeOf = (iso: string, timeZone = 'UTC') =>
  new Date(iso).toLocaleTimeString('en-US', { hour: '2-digit', minute: '2-digit', hour12: false, timeZone });

export const dateTimeOf = (iso: string, timeZone = 'UTC') =>
  new Date(iso).toLocaleString('en-US', { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', timeZone });

export const dash = copy.common.dash;
