/**
 * The reference mock's markup helpers (docs/design/ennead-reference.html, JS lines 540-670) as typed
 * React components. Same elements, attributes, classes and copy as the mock helpers; the tests in
 * src/__tests__/shell/primitives.test.tsx compare against the mock's own string helpers.
 */
import { type CSSProperties, type ButtonHTMLAttributes, type InputHTMLAttributes, type ReactNode, type SelectHTMLAttributes } from 'react';
import type { RouteKey } from '../routes';
import { getTheme, useTheme, type Theme } from '../theme/theme';
import { useBook } from '../theme/book';

/* ---------- icons ---------- */

export const paths: Record<string, string> = {
  desk: 'M4 13a8 8 0 0 1 16 0 M12 13l4-5 M3 18h18',
  opportunities: 'M12 3a9 9 0 1 0 9 9 M12 8a4 4 0 1 0 4 4 M12 12l8-8 M16 4h4v4',
  room: 'M3 17l4-5 3 3 5-7 6 6 M3 21h18 M7 3v4 M12 3v2 M17 3v4',
  orders: 'M4 7h13 M14 4l3 3-3 3 M20 17H7 M10 14l-3 3 3 3',
  receipts: 'M6 3h12v18l-3-2-3 2-3-2-3 2z M9 8h6 M9 12h4',
  mandates: 'M12 2l8 3.5V12q0 6-8 10-8-4-8-10V5.5z M8.5 12l2.5 2.5 4.5-5',
  live: 'M13 2L4 14h7l-1 8 9-12h-7z',
  golive: 'M4 6l2 2 3-4 M4 12l2 2 3-4 M4 18l2 2 3-4 M13 6h8 M13 12h8 M13 18h8',
  guard: 'M8 3h8l5 5v8l-5 5H8l-5-5V8z M8.5 12h7',
  models: 'M7 7h10v10H7z M10 3v4 M14 3v4 M10 17v4 M14 17v4 M3 10h4 M3 14h4 M17 10h4 M17 14h4',
  studio: 'M4 6h8m4 0h4 M4 12h2m4 0h10 M4 18h10m4 0h2 M12 4h4v4h-4z M6 10h4v4H6z M14 16h4v4h-4z',
  strategies: 'M4 5h5v15H4z M11 5h4v15h-4z M16.5 6.5l3.5-1 2.5 13.5-3.5 1z',
  lab: 'M9 3h6 M10 3v6L4.5 19q-1 2 1.5 2h12q2.5 0 1.5-2L14 9V3 M7.5 15h9',
  performance: 'M3 20h18 M6 17v-6 M11 17V5 M16 17v-9 M21 17v-3',
  providers: 'M4 4h6v6H4z M14 4h6v6h-6z M9 15h6v6H9z M7 10v3h10v-3 M12 13v2',
  brokers: 'M3 9l9-6 9 6z M5 11v7m5-7v7m4-7v7m5-7v7 M3 21h18',
  settings: 'M4 7h16 M4 17h16 M8 4v6m8 4v6',
  audit: 'M3 12h4l3-8 4 16 3-8h4',
  search: 'M15 15l6 6 M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0',
  menu: 'M4 7h16 M4 12h16 M4 17h16',
  info: 'M12 21a9 9 0 1 1 0-18 9 9 0 0 1 0 18z M12 11v5 M12 8h.01',
  warn: 'M12 3l10 18H2z M12 10v5 M12 18h.01',
  check: 'M5 12l5 5 9-10',
  play: 'M7 4v16l13-8z',
  pause: 'M7 4h4v16H7z M14 4h4v16h-4z',
  prev: 'M7 5v14 M19 5l-9 7 9 7z',
  next: 'M17 5v14 M5 5l9 7-9 7z',
  shield: 'M12 2l8 3.5V12q0 6-8 10-8-4-8-10V5.5z',
  clock: 'M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0 M12 7v5l3.5 2',
  arrow: 'M5 12h14 M13 6l6 6-6 6',
  lock: 'M6 11h12v10H6z M8.5 11V8a3.5 3.5 0 0 1 7 0v3',
  spark: 'M12 3l2 6.5L20.5 12 14 14.5 12 21l-2-6.5L3.5 12 10 9.5z',
};

export type IconKey = string;

export const Icon = ({ k }: { k: IconKey }) => (
  <span className="ico" aria-hidden="true">
    <svg viewBox="0 0 24 24">
      <path d={paths[k] || paths.desk} />
    </svg>
  </span>
);

/* ---------- small elements ---------- */

export const Pill = ({ children, cl = '' }: { children: ReactNode; cl?: string }) => (
  <span className={'pill ' + cl}>{children}</span>
);

/** The book pill: teal "Paper" or amber "Live", with an optional suffix ("book", "session"). */
export const EnvPill = ({ x = '' }: { x?: string }) => {
  const { env } = useBook();
  const live = env === 'live';
  return <span className={'pill ' + (live ? 'warn' : 'teal')}>{(live ? 'Live' : 'Paper') + (x ? ' ' + x : '')}</span>;
};

type BtnProps = Omit<ButtonHTMLAttributes<HTMLButtonElement>, 'children' | 'className' | 'type'> & {
  label: ReactNode;
  /** `data-do` */
  action?: string;
  /** extra classes, e.g. "primary lg" */
  style_?: string;
  /** `data-arg` */
  arg?: string;
};

export const Btn = ({ label, action, style_ = '', arg = '', ...rest }: BtnProps) => (
  <button type="button" className={'btn ' + style_} data-do={action} data-arg={arg} {...rest}>
    {label}
  </button>
);

export const LinkTo = ({ label, route, style_ = '' }: { label: ReactNode; route: RouteKey; style_?: string }) => (
  <a className={'btn ' + style_} href={'#' + route}>
    {label}
  </a>
);

export const Field = ({ label, children, help }: { label: ReactNode; children: ReactNode; help?: ReactNode }) => (
  <label className="field">
    <span>{label}</span>
    {children}
    {help ? <small>{help}</small> : null}
  </label>
);

type InputProps = Omit<InputHTMLAttributes<HTMLInputElement>, 'name' | 'value' | 'type'> & {
  name: string;
  /** initial value (uncontrolled, like the mock forms) */
  value?: string | number;
  type?: string;
};

export const Input = ({ name, value = '', type = 'text', ...rest }: InputProps) => (
  <input name={name} type={type} defaultValue={value} {...rest} />
);

export type Option = string | number | readonly [string | number, ReactNode];

type SelectProps = Omit<SelectHTMLAttributes<HTMLSelectElement>, 'name' | 'value'> & {
  name: string;
  options: readonly Option[];
  /** initial selection (uncontrolled; remount with `key` to reset) */
  value?: string | number;
};

export const Select = ({ name, options, value, ...rest }: SelectProps) => (
  <select name={name} defaultValue={value === undefined ? undefined : String(value)} {...rest}>
    {options.map((o) => {
      const [v, l] = typeof o === 'object' ? o : [o, o];
      return (
        <option key={String(v)} value={v}>
          {l}
        </option>
      );
    })}
  </select>
);

/* ---------- blocks ---------- */

export const Card = ({
  title,
  children,
  action,
  sub,
}: {
  title: ReactNode;
  children?: ReactNode;
  action?: ReactNode;
  sub?: ReactNode;
}) => (
  <section className="card">
    <div className="cardhead">
      <div>
        <h2>{title}</h2>
        {sub ? <small>{sub}</small> : null}
      </div>
      {action}
    </div>
    {children}
  </section>
);

export const Head = ({ title, sub, actions }: { title: ReactNode; sub: ReactNode; actions?: ReactNode }) => (
  <div className="pagehead">
    <div>
      <h1>{title}</h1>
      <p>{sub}</p>
    </div>
    <div className="actions">{actions}</div>
  </div>
);

export const Row = ({ l, r }: { l: ReactNode; r: ReactNode }) => (
  <div className="row">
    <div>{l}</div>
    <div>{r}</div>
  </div>
);

/**
 * Cells carry the header as `data-label` ("Action" for an empty header); columns listed in
 * `numCols` get class `num` on both the header and the cells.
 */
export const Table = ({
  headers,
  rows,
  numCols = [],
  rowKeys,
}: {
  headers: string[];
  rows: ReactNode[][];
  numCols?: number[];
  rowKeys?: string[];
}) => (
  <div className="tbl">
    <table>
      <thead>
        <tr>
          {headers.map((h, i) => (
            <th key={i} scope="col" className={numCols.includes(i) ? 'num' : ''}>
              {h}
            </th>
          ))}
        </tr>
      </thead>
      <tbody>
        {rows.map((cells, r) => (
          <tr key={rowKeys?.[r] ?? r}>
            {cells.map((x, i) => (
              <td key={i} data-label={String(headers[i] || 'Action').replace(/<[^>]+>/g, '')} className={numCols.includes(i) ? 'num' : ''}>
                {x}
              </td>
            ))}
          </tr>
        ))}
      </tbody>
    </table>
  </div>
);

/** The initials "sigil" (`badge` in the mock). */
export const Badge = ({ t, i = 0 }: { t: ReactNode; i?: number }) => (
  <span className={'sigil t' + (i % 4)} aria-hidden="true">
    {t}
  </span>
);

export const Pair = ({ name, sub }: { name: ReactNode; sub: ReactNode }) => (
  <div>
    <strong>{name}</strong>
    <small>{sub}</small>
  </div>
);

export const Kpi = ({ l, v, f, cls = '' }: { l: ReactNode; v: ReactNode; f: ReactNode; cls?: string }) => (
  <div className="kpi">
    <div className="k">{l}</div>
    <div className={'v ' + cls}>{v}</div>
    <div className="f">{f}</div>
  </div>
);

/** `cls` "warn" (or any class) switches the icon to the warning triangle, like the mock. */
export const Notice = ({ children, cls = '' }: { children: ReactNode; cls?: string }) => (
  <div className={'notice ' + cls}>
    <Icon k={cls ? 'warn' : 'info'} />
    <div>{children}</div>
  </div>
);

export const Empty = ({ children }: { children: ReactNode }) => <div className="empty">{children}</div>;

/* ---------- agents ---------- */

export interface AgentMeta {
  /** colour on dark */
  c: string;
  /** colour on light */
  l: string;
  /** glyph path */
  g: string;
}

/** The nine roles in order: Coordinator ... Outcome reviewer. */
export const AG: readonly AgentMeta[] = [
  { c: '#D7DCE5', l: '#475467', g: 'M12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6z M12 3v6 M12 15v6 M3 12h6 M15 12h6' },
  { c: '#7CC4FF', l: '#1570C9', g: 'M4 5h13v14H6a2 2 0 0 1-2-2z M17 9h3v8a2 2 0 0 1-2 2 M8 9h5 M8 13h5' },
  { c: '#5FD4D6', l: '#0E8A8C', g: 'M7 4v4 M7 16v4 M5 8h4v8H5z M17 3v3 M17 13v5 M15 6h4v7h-4z' },
  { c: '#8E9BFF', l: '#4F5BD5', g: 'M17 5H7l6 7-6 7h10' },
  { c: '#F28DC8', l: '#C2318A', g: 'M4 6h16 M4 12h11 M4 18h6 M18 15l2 2-2 2' },
  { c: '#F5B544', l: '#B26A00', g: 'M5 9h14 M5 15h14 M15 5l-6 14' },
  { c: '#FF9C7A', l: '#D4532A', g: 'M12 21a9 9 0 1 1 0-18 9 9 0 0 1 0 18z M12 16a4 4 0 1 1 0-8 4 4 0 0 1 0 8z M12 12h.01' },
  { c: '#5FD6A5', l: '#0F8A5F', g: 'M2 12q10-13 20 0-10 13-20 0z M12 15a3 3 0 1 1 0-6 3 3 0 0 1 0 6z' },
  { c: '#B8D96A', l: '#5E7F12', g: 'M6 3h12v18l-3-2-3 2-3-2-3 2z M9 10l2 2 4-4' },
];
/** The deterministic gate (role -1) and the user (role -2). */
export const AG_GATE: AgentMeta = { c: '#8FA3B8', l: '#5B6B7F', g: 'M4 12h12 M12 6l6 6-6 6 M20 5v14' };
export const AG_YOU: AgentMeta = { c: '#B5A6FA', l: '#5B45E0', g: 'M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8z M4 21q0-7 8-7t8 7' };

/** Role index 0-8, -1 for the gate, -2 for the user. */
export type AgentRole = number;

export const agentMeta = (role: AgentRole): AgentMeta => (role === -1 ? AG_GATE : role === -2 ? AG_YOU : AG[role]!);

/** Colour says who is acting. Defaults to the current theme. */
export const agentColor = (role: AgentRole, theme: Theme = getTheme()): string => {
  const a = agentMeta(role);
  return theme === 'light' ? a.l : a.c;
};

/** `cls`: "xs" | "lg" | "act" (or a combination). */
export const AGlyph = ({ role, cls = '' }: { role: AgentRole; cls?: string }) => {
  const { theme } = useTheme();
  const a = agentMeta(role);
  return (
    <span className={'ag ' + cls} style={{ '--c': agentColor(role, theme) } as CSSProperties} aria-hidden="true">
      <svg viewBox="0 0 24 24">
        <path d={a.g} />
      </svg>
    </span>
  );
};

/** One crew member's state; the mock derives it from the run clock. */
export type CrewState = 'queued' | 'done' | 'idle' | 'think' | 'tool' | 'wait' | 'answer';

/** The 3x3 crew mark. `states` omitted: every dot is lit (brand mark). */
export const Mark = ({ states }: { states?: readonly CrewState[] | null }) => {
  const { theme } = useTheme();
  return (
    <span className="mark" aria-hidden="true">
      {AG.map((_, i) => {
        const st = states?.[i];
        const cls = !states ? 'on' : st === 'think' || st === 'tool' ? 'act' : st === 'queued' ? '' : st === 'done' ? 'idle' : 'on';
        return <i key={i} style={{ '--c': agentColor(i, theme) } as CSSProperties} className={cls} />;
      })}
    </span>
  );
};

/**
 * Ennead_10 animated mark (mock `logoSVG`): nine agent dots that draw together into one decision and return to
 * their posts; the centre dot is the accent, the others take the agent colours. Decorative.
 */
export const Logo = () => {
  const { theme } = useTheme();
  const P = [5, 15, 25];
  const dots: ReactNode[] = [];
  for (let r = 0; r < 3; r++)
    for (let q = 0; q < 3; q++) {
      const i = r * 3 + q;
      const x = P[q]!;
      const y = P[r]!;
      const mid = i === 4;
      dots.push(
        <circle
          key={i}
          className={mid ? 'lg-mid' : 'lg-dot'}
          cx={x}
          cy={y}
          r={mid ? 3.4 : 3}
          style={
            {
              '--tx': (15 - x) * 0.44 + 'px',
              '--ty': (15 - y) * 0.44 + 'px',
              '--d': (Math.abs(q - 1) + Math.abs(r - 1)) * 0.07 + 's',
              fill: mid ? 'var(--accent)' : agentColor(i, theme),
            } as CSSProperties
          }
        />,
      );
    }
  return (
    <svg className="logo" viewBox="0 0 30 30" aria-hidden="true">
      <circle className="lg-ring" cx={15} cy={15} r={3.4} />
      {dots}
    </svg>
  );
};

/** Mock `brandHTML()`: the logo and the "Ennead AI" wordmark, used by the rail brand link and the mobile brand. */
export const Brand = () => (
  <>
    <Logo />
    <b className="wordmark">
      Ennead<span className="ai">AI</span>
    </b>
  </>
);

/* ---------- tags ---------- */

const TS = {
  n: ['rgba(var(--ink),.07)', 'var(--sub)'],
  b: ['var(--blue-bg)', 'var(--blue-t)'],
  a: ['var(--amber-bg)', 'var(--amber-t)'],
  g: ['var(--green-bg)', 'var(--green-t)'],
  r: ['var(--red-bg)', 'var(--red-t)'],
  v: ['var(--violet-bg)', 'var(--violet-t)'],
} as const;

/**
 * The mock's `TS` table keyed by its one-letter colour code (`n`, `b`, `a`, `g`, `r`, `v`): [background, colour].
 * Evidence cards pick a letter per card type (mock `EV_TYPE`); unknown letters fall back to `n`.
 */
export const tagStyleByLetter = (letter: string): readonly [string, string] =>
  Object.hasOwn(TS, letter) ? TS[letter as keyof typeof TS] : TS.n;

/** Event-kind tag colours. Unknown kinds fall back to Observe. */
export const tagStyle: Record<string, readonly [string, string]> = {
  Observe: TS.n,
  Decision: TS.b,
  Plan: TS.b,
  Dissent: TS.a,
  Order: TS.n,
  Buy: TS.g,
  Sell: TS.r,
  Asked: TS.v,
  Answered: TS.v,
  Review: TS.g,
  Gate: TS.n,
};

export const Tag = ({ kind }: { kind: string }) => {
  const t = tagStyle[kind] || tagStyle.Observe!;
  return (
    <span className="tg" style={{ background: t[0], color: t[1] }}>
      {kind}
    </span>
  );
};

/* ---------- spark ---------- */

/**
 * Sparkline. `vals` are drawn, not summed: they only set path geometry. Pass the series as the
 * server sent it (numbers, or Decimal strings which are converted for drawing only).
 */
export const Spark = ({ vals, color }: { vals: readonly (number | string)[]; color: string }) => {
  const v = vals.map(Number);
  const mn = Math.min(...v);
  const mx = Math.max(...v);
  const d = v
    .map((x, i) => (i ? 'L' : 'M') + ((i * 84) / (v.length - 1)).toFixed(1) + ' ' + (27 - ((x - mn) / (mx - mn || 1)) * 24).toFixed(1))
    .join(' ');
  return (
    <svg className="spark" viewBox="0 0 84 30" aria-hidden="true">
      <path d={d} fill="none" style={{ stroke: color }} strokeWidth="1.6" strokeLinecap="round" />
    </svg>
  );
};
