/**
 * Departures primitives. FROZEN API: screens build only from these plus tokens.css custom
 * properties. Add new primitives in your own screen folder; do not change these signatures.
 *
 * Money arrives from the server as decimal strings. Never parse money for arithmetic here:
 * display only. Gain and loss always carry a sign or arrow, never colour alone.
 */
import {
  forwardRef,
  useEffect,
  useId,
  useRef,
  type ButtonHTMLAttributes,
  type InputHTMLAttributes,
  type ReactNode,
  type SelectHTMLAttributes,
  type TextareaHTMLAttributes,
} from 'react';
import './primitives.css';

type Tone = 'neutral' | 'plan' | 'live' | 'gain' | 'loss' | 'solid';

export function Button({
  kind = 'secondary',
  size = 'md',
  busy = false,
  children,
  ...rest
}: { kind?: 'primary' | 'secondary' | 'danger' | 'ghost'; size?: 'sm' | 'md'; busy?: boolean } & ButtonHTMLAttributes<HTMLButtonElement>) {
  return (
    <button
      type="button"
      className="d-btn"
      data-kind={kind}
      data-size={size}
      aria-busy={busy || undefined}
      {...rest}
      disabled={busy || rest.disabled}
    >
      {children}
    </button>
  );
}

/** A link styled as a button (hash navigation). */
export const LinkButton = ({
  href,
  kind = 'secondary',
  onClick,
  children,
}: {
  href: string;
  kind?: 'primary' | 'secondary' | 'ghost';
  onClick?: () => void;
  children: ReactNode;
}) => (
  <a className="d-btn" data-kind={kind} href={href} onClick={onClick}>
    {children}
  </a>
);

export const Pill = ({ tone = 'neutral', children, title }: { tone?: Tone; children: ReactNode; title?: string }) => (
  <span className="d-pill" data-tone={tone} title={title}>
    {children}
  </span>
);

/** Condensed tracked caps, for board labels only. */
export const Label = ({ children, as: As = 'span' }: { children: ReactNode; as?: 'span' | 'p' | 'h2' | 'h3' }) => (
  <As className="d-label">{children}</As>
);

export function Panel({
  title,
  label,
  actions,
  flush = false,
  children,
  id,
}: {
  title?: ReactNode;
  /** Board-style label shown instead of a title. */
  label?: ReactNode;
  actions?: ReactNode;
  /** No body padding (tables, boards). */
  flush?: boolean;
  children: ReactNode;
  id?: string;
}) {
  const head = title || label || actions;
  return (
    <section className="d-panel" data-flush={flush || undefined} id={id} aria-label={typeof title === 'string' ? title : undefined}>
      {head ? (
        <header>
          {title ? <h2>{title}</h2> : <Label>{label}</Label>}
          {actions}
        </header>
      ) : null}
      <div className="d-panel-body">{children}</div>
    </section>
  );
}

export const Stat = ({ label, value, note, tone }: { label: ReactNode; value: ReactNode; note?: ReactNode; tone?: 'plan' | 'live' }) => (
  <div className="d-stat">
    <Label>{label}</Label>
    <b style={tone ? { color: `var(--${tone})` } : undefined}>{value}</b>
    {note ? <small>{note}</small> : null}
  </div>
);

/** The horizontal status strip under the top bar. Children are Stat. */
export const StatusStrip = ({ children, label }: { children: ReactNode; label: string }) => (
  <div className="d-strip" role="group" aria-label={label}>
    {children}
  </div>
);

const USD = new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD', minimumFractionDigits: 2, maximumFractionDigits: 2 });

/** Formats a decimal string as USD for display. Returns '—' for empty values. */
export function formatUsd(value: string | null | undefined): string {
  if (value === null || value === undefined || value === '') return '—';
  return USD.format(value as `${number}`);
}

/**
 * Money. `signed` shows ▲/▼ and +/− and colours by direction; the arrow carries the meaning, so
 * colour is never the only signal.
 */
export function Money({ value, signed = false }: { value: string | null | undefined; signed?: boolean }) {
  if (!signed || value === null || value === undefined || value === '') return <span className="d-money">{formatUsd(value)}</span>;
  const negative = value.trim().startsWith('-');
  const zero = /^-?0*(\.0*)?$/.test(value.trim());
  const abs = negative ? value.trim().slice(1) : value.trim();
  const dir = zero ? 'flat' : negative ? 'down' : 'up';
  const arrow = dir === 'up' ? '▲ +' : dir === 'down' ? '▼ −' : '';
  return (
    <span className="d-money" data-dir={dir}>
      {arrow}
      {formatUsd(abs)}
    </span>
  );
}

export type BoardStatus = 'scheduled' | 'boarding' | 'in-flight' | 'departed' | 'delayed' | 'diverted' | 'cancelled';
const STATUS_TONE: Record<BoardStatus, string> = {
  scheduled: 'var(--plan)',
  boarding: 'var(--plan)',
  'in-flight': 'var(--live)',
  departed: 'var(--ink-2)',
  delayed: 'var(--plan)',
  diverted: 'var(--loss)',
  cancelled: 'var(--ink-3)',
};

/** One row of a departures-style board: time, subject, detail, status word. */
export const BoardRow = ({ time, subject, detail, status, statusLabel }: { time: ReactNode; subject: ReactNode; detail?: ReactNode; status: BoardStatus; statusLabel?: string }) => (
  <tr>
    <td>{time}</td>
    <td>
      <div>{subject}</div>
      {detail ? <small style={{ color: 'var(--ink-2)' }}>{detail}</small> : null}
    </td>
    <td className="d-board-status" style={{ color: STATUS_TONE[status] }}>
      {statusLabel ?? status.replace('-', ' ')}
    </td>
  </tr>
);

export const Board = ({ label, children }: { label: string; children: ReactNode }) => (
  <table className="d-board" aria-label={label}>
    <tbody>{children}</tbody>
  </table>
);

export interface Column<T> {
  key: string;
  header: ReactNode;
  cell: (row: T) => ReactNode;
  numeric?: boolean;
}

export function Table<T>({ label, columns, rows, rowKey, empty }: { label: string; columns: Column<T>[]; rows: T[]; rowKey: (row: T) => string; empty?: ReactNode }) {
  if (!rows.length) return <Empty>{empty ?? 'Nothing here yet.'}</Empty>;
  return (
    <div className="d-table-wrap">
      <table className="d-table" aria-label={label}>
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
                <td key={c.key} className={c.numeric ? 'num' : undefined}>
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

/** A label/value line inside a panel. */
export const Row = ({ l, r }: { l: ReactNode; r: ReactNode }) => (
  <div className="d-row">
    <span>{l}</span>
    <span>{r}</span>
  </div>
);

export const Notice = ({ tone = 'neutral', children }: { tone?: 'neutral' | 'plan' | 'loss' | 'live'; children: ReactNode }) => (
  <div className="d-notice" data-tone={tone} role={tone === 'loss' ? 'alert' : 'status'}>
    {children}
  </div>
);

export const Empty = ({ children }: { children: ReactNode }) => <div className="d-empty">{children}</div>;

export const Skeleton = ({ lines = 3 }: { lines?: number }) => (
  <div aria-busy="true" aria-label="Loading" style={{ display: 'grid', gap: 10 }}>
    {Array.from({ length: lines }, (_, i) => (
      <span key={i} className="d-skel" style={{ width: `${90 - i * 12}%` }} />
    ))}
  </div>
);

/** A labelled control. `help` explains; `error` replaces help and is announced. */
export const Field = ({ label, help, error, children }: { label: ReactNode; help?: ReactNode; error?: ReactNode; children: ReactNode }) => (
  <label className="d-field">
    <span>{label}</span>
    {children}
    {error ? (
      <small className="d-field-error" role="alert">
        {error}
      </small>
    ) : help ? (
      <small className="d-field-help">{help}</small>
    ) : null}
  </label>
);
export const Input = forwardRef<HTMLInputElement, InputHTMLAttributes<HTMLInputElement>>((p, ref) => (
  <input ref={ref} className="d-input" {...p} />
));
Input.displayName = 'Input';
export const Select = forwardRef<HTMLSelectElement, SelectHTMLAttributes<HTMLSelectElement>>((p, ref) => (
  <select ref={ref} className="d-select" {...p} />
));
Select.displayName = 'Select';
export const TextArea = forwardRef<HTMLTextAreaElement, TextareaHTMLAttributes<HTMLTextAreaElement>>((p, ref) => (
  <textarea ref={ref} className="d-textarea" {...p} />
));
TextArea.displayName = 'TextArea';

export function Tabs<K extends string>({ label, tabs, value, onChange }: { label: string; tabs: { key: K; label: ReactNode }[]; value: K; onChange: (k: K) => void }) {
  return (
    <div className="d-tabs" role="tablist" aria-label={label}>
      {tabs.map((t) => (
        <button key={t.key} role="tab" aria-selected={t.key === value} onClick={() => onChange(t.key)}>
          {t.label}
        </button>
      ))}
    </div>
  );
}

/** A native modal dialog. Controlled: render it with `open` and close via `onClose`. */
export function Dialog({ open, title, onClose, children }: { open: boolean; title: ReactNode; onClose: () => void; children: ReactNode }) {
  const ref = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (open && !d.open) d.showModal();
    if (!open && d.open) d.close();
  }, [open]);
  return (
    <dialog ref={ref} className="d-dialog" onClose={onClose} onCancel={onClose} aria-labelledby={titleId}>
      {open ? (
        <>
          <header>
            <h2 id={titleId}>{title}</h2>
            <Button kind="ghost" size="sm" aria-label="Close dialog" onClick={onClose}>
              ✕
            </Button>
          </header>
          <div className="d-dialog-body">{children}</div>
        </>
      ) : null}
    </dialog>
  );
}

export const Actions = ({ children }: { children: ReactNode }) => <div className="d-actions">{children}</div>;

/** Page heading used by every screen: title, one-line purpose, actions on the right. */
export const PageHead = ({ title, lede, actions }: { title: ReactNode; lede?: ReactNode; actions?: ReactNode }) => (
  <div style={{ display: 'flex', alignItems: 'flex-end', justifyContent: 'space-between', gap: 16, flexWrap: 'wrap', marginBottom: 20 }}>
    <div>
      <h1 style={{ fontSize: 'var(--t-2xl)', fontWeight: 600, lineHeight: 1.15 }}>{title}</h1>
      {lede ? <p style={{ color: 'var(--ink-2)', marginTop: 4, maxWidth: '70ch' }}>{lede}</p> : null}
    </div>
    {actions ? <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>{actions}</div> : null}
  </div>
);
