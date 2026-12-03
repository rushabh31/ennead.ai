/** The trade chart (mock `chartMarkup`): candles, agent pins, plan zones and lines, fills, your call, the P&L pill, one hit button per candle. */
import { useRef, type CSSProperties, type ReactNode } from 'react';
import { agentColor } from '../ui/primitives';
import { money, smoney } from '../ui/format';
import { useTheme } from '../theme';
import { atBar, negate, planAt, tradeAt, type ExitCause, type Level, type RoomData, type SellMark } from './data';
import { EVENT } from './events';
import { levelsAt, useNegotiation, type Negotiation } from './negotiation';
import { DragHandle } from './DragHandle';
import { axisTicks, pc, scaleFor, xpFor } from './geometry';

interface Props {
  d: RoomData;
  /** shown bar */
  sh: number;
  filter: number | null;
  hover: number | null;
  /** a candle click (filters the transcript); absent in the static views */
  onCandle?: (bar: number) => void;
  /** Story and other static uses (mock `chartStatic`): no `.hit` buttons and no drag handles */
  staticMode?: boolean;
  /** the negotiable plan: draws the selected point's levels and, when it is editable, the drag handles */
  neg?: Negotiation | null;
  /** the handles are shown (Room decides: pending, live tape, Live view, not scrubbed) */
  handles?: boolean;
}

/** Move focus to the trade chart (D's evidence jump calls it after switching to Live). */
export function focusChart(): void {
  const el = document.querySelector<HTMLElement>('#tv .tvchart');
  if (!el) return;
  if (!el.hasAttribute('tabindex')) el.setAttribute('tabindex', '-1');
  el.focus({ preventScroll: true });
}

type Tag = readonly [price: number, label: string, bg: string, fg: string];

export function Chart({ d, sh, filter, hover, onCandle, staticMode = false, neg: given, handles = false }: Props) {
  useTheme();
  // without a negotiation from the caller (D's Story chart), read the shared store so the levels match the call card
  const stored = useNegotiation(given === undefined ? d.runId : undefined, given === undefined ? undefined : null);
  const neg = given ?? (given === undefined ? stored : null);
  const plotRef = useRef<HTMLDivElement>(null);
  const t = tradeAt(d, sh);
  const bars = d.bars;
  const last = Math.min(sh, bars.length - 1);
  const N = d.slots;
  const xp = xpFor(N);
  const clockLabel = d.label;
  /** the bar at a position, the last one when the position is past it (a wall-clock event in a minute with no bar yet) */
  const barAt = (i: number) => bars[Math.max(0, Math.min(i, bars.length - 1))]!;
  const plan = planAt(d, sh);
  const planned = (plan?.levels ?? []).filter((l) => l.from <= sh);
  // while the decision waits, the plan levels follow the selected grid point (a draft or the crew's)
  const P = d.pending ? (neg?.point ?? null) : null;
  const levels = levelsAt(planned, P);
  const lvl = (kind: string): Level | undefined => levels.find((l) => l.kind === kind);
  const t2 = lvl('target2');
  const t1 = lvl('target1');
  const entryLevel = lvl('entry');
  const raised = t.v2Bar !== null ? lvl('stop_raised') : undefined;
  const baseStop = lvl('stop') ?? lvl('old_stop');
  const limit = d.proposal?.limit_price ?? entryLevel?.price;

  const nums = bars.flatMap((b) => [Number(b.high), Number(b.low)]);
  // the scale ignores the draft (a drag never rescales the plot) but spans the whole grid
  const gridEnds = neg?.options ? [neg.stops[0], neg.stops.at(-1), neg.targets[0], neg.targets.at(-1)] : [];
  const sc = scaleFor([
    ...nums,
    ...planned.map((l) => Number(l.price)),
    ...gridEnds.filter((v): v is string => !!v).map(Number),
  ]);
  const { yp } = sc;

  const g: ReactNode[] = [];
  let key = 0;
  const add = (node: ReactNode) => g.push(<Keyed key={key++}>{node}</Keyed>);
  const tags: Tag[] = [];
  const mk = (x: number, top: string, tf: string, cls: string, text: string, k: string, minor = false) =>
    add(
      <div className={'mk ov k-' + k + ' ' + cls + (minor ? ' minor' : '')} style={{ left: pc(x), top, transform: tf }}>
        {text}
      </div>,
    );
  const pt = (x: number, price: string, color: string, k: string) =>
    add(<i className={'pt ov k-' + k} style={{ left: pc(x), top: pc(yp(Number(price))), background: color }} />);

  sc.grid.forEach((p) => add(<i className="gl" style={{ top: pc(yp(p)) }} />));
  add(<i className="future" style={{ left: pc(((last + 1) / N) * 100) }} />);
  if (filter !== null && filter <= sh) add(<i className="band band-f" style={{ left: pc((filter / N) * 100) }} />);
  add(
    <i
      className="band"
      id="hoverBand"
      hidden={hover === null}
      style={hover === null ? undefined : { left: (hover / N) * 100 + '%' }}
    />,
  );

  const planEv = t.vis.find((e) => e.type === EVENT.proposalCreated);
  if (planEv && !t.declined && limit) {
    const s = xp(planEv.bar);
    const end = t.exit ? xp(t.exit.bar) : 100;
    const t1End = t.t1 ? xp(t.t1.bar) : end;
    const v2x = t.v2Bar !== null ? xp(t.v2Bar) : null;
    const entryLo = yp(Number(limit)) + 2.5;
    const stopY = baseStop ? yp(Number(baseStop.price)) : null;
    const z = (x0: number, x1: number, hi: number, lo: number, cls: string, label: string, k: string) => {
      if (x1 > x0)
        add(
          <div
            className={'zone ov k-' + k + ' ' + cls}
            style={{
              left: pc(x0),
              width: pc(x1 - x0),
              top: pc(hi),
              height: pc(lo - hi),
            }}
          >
            {label ? <span>{label}</span> : null}
          </div>,
        );
    };
    const ln = (x0: number, x1: number, y: number, cls: string, k: string) => {
      if (x1 > x0)
        add(<i className={'hln ov k-' + k + ' ' + cls} style={{ left: pc(x0), width: pc(x1 - x0), top: pc(y) }} />);
    };
    const fullAt = t.full ? xp(t.buys.at(-1)!.bar + 1) : end;
    if (t2 && t1)
      z(
        s,
        end,
        yp(Number(t2.price)),
        yp(Number(t1.price)),
        'z-rew2',
        t.exit || !t2.pnl ? '' : `Target 2 · ${smoney(t2.pnl)}`,
        'plan',
      );
    if (t1)
      z(
        s,
        t1End,
        yp(Number(t1.price)),
        yp(Number(limit)),
        'z-rew',
        t.t1 || !t1.pnl ? '' : `Target 1 · ${smoney(t1.pnl)}`,
        'plan',
      );
    z(s, fullAt, yp(Number(limit)), entryLo, 'z-entry', '', 'plan');
    if (stopY !== null)
      z(
        s,
        v2x ?? end,
        entryLo,
        stopY,
        'z-risk',
        v2x !== null || t.exit || !d.proposal ? '' : `Risk · ${smoney(negate(P?.planned_loss ?? d.proposal.planned_loss))}`,
        'plan',
      );
    if (t2) ln(s, end, yp(Number(t2.price)), 'ln-target', 'plan');
    if (t1) ln(s, t1End, yp(Number(t1.price)), 'ln-target', 'plan');
    if (stopY !== null) ln(s, v2x ?? end, stopY, 'ln-stop', 'plan');
    if (v2x !== null && raised && t1 && stopY !== null) {
      const ry = yp(Number(raised.price));
      const entryY = yp(Number(entryLevel?.price ?? limit));
      z(v2x, end, yp(Number(t1.price)), ry, 'z-risk', '', 'v2');
      z(v2x, end, ry, entryY, 'z-lock', t.exit || !raised.pnl ? '' : `Locked in · ${smoney(raised.pnl)}`, 'v2');
      ln(v2x, end, stopY, 'ln-ghost', 'v2');
      ln(v2x, end, ry, 'ln-stop', 'v2');
      add(
        <i
          className="ldr ov k-v2"
          style={{
            left: pc(v2x),
            top: pc(ry),
            height: pc(stopY - ry),
            borderLeft: '1px dashed rgba(240,107,107,.55)',
          }}
        />,
      );
      mk(
        end,
        `calc(${pc(stopY)} + 5px)`,
        'translateX(-100%)',
        'plain mk-ghost',
        'old stop ' + baseStop!.price,
        'v2',
        true,
      );
    }
    if (stopY !== null)
      mk(
        s,
        `calc(${pc(stopY)} + 5px)`,
        'translateX(0)',
        'plain mk-v1',
        'Plan v1 · ' + clockLabel(planEv.bar),
        'plan',
        true,
      );
    const limitBar = plan?.timeLimitBar ?? null;
    if (limitBar !== null && (!t.exit || t.exit.bar >= limitBar - 2)) {
      add(<i className="vln vl-limit" style={{ left: pc(xp(limitBar)) }} />);
      add(
        <span className="vlabel" style={{ left: pc(xp(limitBar)) }}>
          {'Time limit ' + clockLabel(limitBar)}
        </span>,
      );
    }
    if (handles && !staticMode && neg?.options && neg.editable) {
      const box = () => plotRef.current?.getBoundingClientRect() ?? null;
      g.push(<DragHandle key="drag-stop" kind="stop" neg={neg} yp={yp} plot={box} />);
      if (neg.options.bounds.target2 && t2) g.push(<DragHandle key="drag-t2" kind="t2" neg={neg} yp={yp} plot={box} />);
    }
    const green: [string, string] = ['var(--green-bg)', 'var(--green-t)'];
    if (t2) tags.push([Number(t2.price), 'T2 ' + t2.price, ...green]);
    if (t1) tags.push([Number(t1.price), 'T1 ' + t1.price, ...green]);
    if (!t.exit) {
      const stop = raised ?? baseStop;
      if (stop) tags.push([Number(stop.price), 'STOP ' + stop.price, 'var(--red)', '#fff']);
    }
  }

  const monitorAt = (i: number) => (t.sells.some((x) => x.cause === 'agent_exit' && x.requestBar === i) ? [7] : []);
  for (let i = 0; i <= last; i++) {
    const b = bars[i]!;
    const up = Number(b.close) >= Number(b.open);
    const top = Math.max(Number(b.open), Number(b.close));
    const bot = Math.min(Number(b.open), Number(b.close));
    add(
      <>
        <i
          className="wk"
          style={{
            left: pc(xp(i)),
            top: pc(yp(Number(b.high))),
            height: pc(yp(Number(b.low)) - yp(Number(b.high))),
            background: up ? 'var(--green)' : 'var(--red)',
          }}
        />
        <i
          className={'bd ' + (up ? 'up' : 'dn') + (i === last ? ' last' : '')}
          style={{
            left: pc(xp(i)),
            top: pc(yp(top)),
            height: pc(yp(bot) - yp(top)),
          }}
        />
        {[...new Set([...t.vis.filter((e) => e.bar === i).map((e) => e.role), ...monitorAt(i)])].slice(0, 3).map((role, j) => (
          <i
            key={role}
            className="pin"
            style={{
              left: pc(xp(i)),
              bottom: 3 + j * 8 + 'px',
              background: agentColor(role),
            }}
          />
        ))}
      </>,
    );
  }

  const dec = d.decision;
  if (d.decisionBar !== null && sh >= d.decisionBar && !t.gate) {
    const b = barAt(d.decisionBar);
    const txt = d.auto
      ? 'Inside your limits'
      : t.declined
        ? 'You declined'
        : dec?.status === 'approved'
          ? 'You approved'
          : 'Your call';
    const y = yp(Number(b.high) + 0.07);
    pt(xp(d.decisionBar), String(Number(b.high) + 0.07), 'var(--accent)', 'q');
    mk(xp(d.decisionBar), `calc(${pc(y)} - 9px)`, 'translate(-50%,-100%)', 'mk-q', txt, 'q');
  }
  if (t.declined && d.decisionBar !== null)
    mk(
      xp(d.decisionBar),
      `calc(${pc(yp(Number(barAt(d.decisionBar).low)))} + 10px)`,
      'translateX(-50%)',
      'mk-gate',
      'Declined · no order sent',
      'q',
    );
  if (t.gate)
    mk(
      xp(t.gate.bar),
      `calc(${pc(yp(Number(barAt(t.gate.bar).low)))} + 10px)`,
      'translateX(-50%)',
      'mk-gate',
      'Entry blocked',
      'plan',
    );

  // one marker per sell, coloured and worded by its cause (deviation room-exit-cause-marker); partial sells sit where
  // the mock's Target 1 marker does (before Plan v2), closing sells where its exit marker does (after it)
  const drawSell = ({ ev: f, cause, closes }: SellMark) => {
    const [color, cls, partial, words] = SELL[cause];
    const k = partial || !closes ? 't1' : 'exit';
    const n = -f.qty + ' @ ' + f.price;
    pt(xp(f.bar), f.price, color === 'monitor' ? agentColor(7) : color, k);
    if (k === 't1')
      mk(
        xp(f.bar),
        `calc(${pc(yp(Number(barAt(f.bar).high)))} - 8px)`,
        'translate(calc(-100% - 8px),-100%)',
        cls,
        (cause === 'agent_exit' ? 'Position monitor' : 'Target 1') + ' · sold ' + n,
        k,
      );
    else mk(xp(f.bar), `calc(${pc(yp(Number(barAt(f.bar).low)))} + 12px)`, 'translateX(-50%)', cls, `Exit · ${words} · ${n}`, k);
  };
  const quantity = d.proposal?.quantity;
  if (t.buys.length) {
    t.buys.forEach((f) => pt(xp(f.bar), f.price, 'var(--blue)', 'entry'));
    const lb = t.buys.at(-1)!.bar;
    const avg = t.avg;
    const text = t.full
      ? 'Bought ' + t.buyQty + (avg ? ' · avg ' + avg : '')
      : 'Bought ' + t.buyQty + (quantity ? ' of ' + quantity : '') + (avg ? ' @ ' + avg : '');
    mk(xp(lb), `calc(${pc(yp(Number(barAt(lb).low)))} + 12px)`, 'translateX(-50%)', 'mk-entry', text, 'entry');
  } else if (t.submitted && !t.exit && d.proposal) {
    const at = t.vis.find((e) => e.type === EVENT.orderAcknowledged)!.bar;
    mk(
      xp(at),
      `calc(${pc(yp(Number(barAt(at).low)))} + 12px)`,
      'translateX(-50%)',
      'mk-entry',
      `Limit order · ${d.proposal.quantity} @ ≤${d.proposal.limit_price}`,
      'entry',
    );
  }
  t.sells.filter((x) => !x.closes).forEach(drawSell);
  if (t.v2Bar !== null) {
    const x = xp(t.v2Bar);
    add(
      <i
        className="ldr ov k-v2"
        style={{
          left: pc(x),
          top: '26px',
          height: `calc(${pc(yp(Number(barAt(t.v2Bar).high)))} - 32px)`,
        }}
      />,
    );
    mk(x, '2px', 'translateX(-50%)', 'mk-v2', 'Plan v2' + (raised ? ' · stop raised to ' + raised.price : ''), 'v2');
  }
  t.sells.filter((x) => x.closes).forEach(drawSell);
  const strategy = d.strategyName && d.strategyBar !== null && sh >= d.strategyBar && !t.declined && d.status !== 'Abstained' ? d.strategyName : null;
  if (strategy)
    add(
      <div className="mk ov k-plan plain mk-v1" style={{ left: '6px', top: 'calc(100% - 42px)' }}>
        {strategy + ' · predicted levels'}
      </div>,
    );
  const close = bars[last]!.close;
  add(<i className="hln ln-last" style={{ left: 0, width: '100%', top: pc(yp(Number(close))) }} />);
  add(<i className="vln vl-cursor" style={{ left: pc(xp(last)) }} />);
  const pnl = atBar(d.pnlByBar, last, d.marketPnl, d.clock.bar);
  if (pnl !== null) {
    const lossy = pnl.startsWith('-');
    add(
      <div
        className="pnl"
        style={{
          left: pc(xp(last)),
          top: `calc(${pc(yp(Number(close)))} - 13px)`,
          transform: 'translateX(14px)',
          background: lossy ? 'var(--red)' : 'var(--green)',
          color: '#fff',
        }}
      >
        {smoney(pnl)}
        {t.exit ? ' closed' : ''}
      </div>,
    );
  }
  if (!staticMode)
    for (let i = 0; i <= last; i++)
    add(
      <button
        type="button"
        className="hit"
        data-do="candle"
        data-arg={String(i)}
        data-hbar={String(i)}
        style={{ left: pc((i / N) * 100) }}
        aria-label={`Candle ${clockLabel(i)} ET, close ${money(bars[i]!.close)}. Show its commentary`}
        onClick={() => onCandle?.(i)}
      />,
    );
  tags.push([Number(close), 'LAST ' + close, 'var(--strong)', 'var(--bg)']);
  const gut: ReactNode[] = [
    ...sc.grid
      .filter((p) => !tags.some((tg) => Math.abs(tg[0] - p) < 0.09))
      .map((p) => (
        <span key={'a' + p} className="axl" style={{ top: pc(yp(p)) }}>
          {p.toFixed(2)}
        </span>
      )),
    ...tags.map((tg) => (
      <span
        key={'t' + tg[1]}
        className="tag"
        style={
          {
            top: pc(yp(tg[0])),
            background: tg[2],
            color: tg[3],
          } as CSSProperties
        }
      >
        {tg[1]}
      </span>
    )),
  ];
  const held = t.held;
  const closed = t.sells.find((x) => x.closes);
  const summary =
    `${d.symbol} one-minute candles through ${clockLabel(last)} ET. Last ${money(close)}. ` +
    (held ? `${held} shares held. ` : '') +
    (strategy ? `Strategy ${strategy}. ` : '') +
    (closed ? `Closed by ${SELL[closed.cause][3]} at ${clockLabel(closed.ev.bar)} ET. ` : '') +
    (pnl !== null ? `Market P&L ${smoney(pnl)}.` : '');
  return (
    <div className="tvchart" role="group" aria-label={summary}>
      <div className="plot" ref={plotRef}>
        {g}
      </div>
      <div className="gut" aria-hidden="true">
        {gut}
      </div>
      <div className="taxis" aria-hidden="true">
        {axisTicks(N).map((i) => (
          <span key={i} style={{ left: pc(xp(i)) }}>
            {clockLabel(i)}
          </span>
        ))}
      </div>
    </div>
  );
}

/** per cause: dot colour ('monitor' = agent 7), marker class, drawn as the partial (Target 1) marker, words after "Exit ·" */
const SELL: Record<ExitCause, readonly [string, string, boolean, string]> = {
  scale_out: ['var(--green)', 'mk-t1', true, 'target 1'],
  final_target: ['var(--green)', 'mk-t1', false, 'target 2'],
  stop: ['var(--red)', 'mk-exit', false, 'stop hit'],
  stop_breached: ['var(--red)', 'mk-exit', false, 'stop hit'],
  trailing: ['var(--red)', 'mk-exit', false, 'stop hit'],
  flatten: ['var(--red)', 'mk-exit', false, 'your flatten'],
  time_stop: ['var(--amber)', 'mk-gate', false, 'time limit'],
  session_close: ['var(--amber)', 'mk-gate', false, 'session close'],
  agent_exit: ['monitor', 'mk-gate', false, 'Position monitor'],
};

const Keyed = ({ children }: { children: ReactNode }) => <>{children}</>;
