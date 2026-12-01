/**
 * A plan handle on the chart (v8 `dragHandle` and its pointer/keyboard listeners). A drag or an arrow key only picks
 * one of the grid's values; the card, ladder, zones and tags re-render from that `PlanPoint` with no request.
 * `Number()` is used for drawing only: to place the handle and to find the grid value nearest the pointer.
 */
import { useEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from 'react';
import { announce } from '../shell/announce';
import { money } from '../ui/format';
import { pc } from './geometry';
import type { Negotiation, PlanKind } from './negotiation';

interface Props {
  kind: PlanKind;
  neg: Negotiation;
  /** price → percent from the plot's top */
  yp: (n: number) => number;
  /** the plot's box, read on each move */
  plot: () => DOMRect | null;
}

const NAME: Record<PlanKind, string> = { stop: 'Stop', t2: 'Target 2' };

export function DragHandle({ kind, neg, yp, plot }: Props) {
  const [dragging, setDragging] = useState(false);
  const [say, setSay] = useState(0);
  const raf = useRef(0);
  const negRef = useRef(neg);
  negRef.current = neg;
  const P = neg.point;
  const price = kind === 'stop' ? P?.stop_trigger : P?.target2;

  // one announcement per gesture, once the new point has rendered
  useEffect(() => {
    if (!say || !P) return;
    const level = kind === 'stop' ? P.stop_trigger : P.target2;
    announce(`${NAME[kind]} ${level ? money(level) : ''}. Planned loss ${money(P.planned_loss)}. ${P.issues.length} objections.`);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [say]);
  useEffect(() => () => cancelAnimationFrame(raf.current), []);

  if (!price) return null;
  const values = kind === 'stop' ? neg.stops : neg.targets;

  const pick = (clientY: number) => {
    const box = plot();
    if (!box || !box.height) return;
    const y = ((clientY - box.top) / box.height) * 100;
    let best: string | undefined;
    let dist = Infinity;
    for (const v of values) {
      const dd = Math.abs(yp(Number(v)) - y);
      if (dd < dist) {
        dist = dd;
        best = v;
      }
    }
    if (best !== undefined) negRef.current.setDraft(kind, best);
  };

  const onPointerDown = (e: PointerEvent<HTMLButtonElement>) => {
    e.preventDefault();
    try {
      e.currentTarget.setPointerCapture?.(e.pointerId);
    } catch {
      /* capture is best effort (jsdom, an already released pointer) */
    }
    setDragging(true);
  };
  const onPointerMove = (e: PointerEvent<HTMLButtonElement>) => {
    if (!dragging || raf.current) return;
    const y = e.clientY;
    raf.current = requestAnimationFrame(() => {
      raf.current = 0;
      pick(y);
    });
  };
  const end = (e: PointerEvent<HTMLButtonElement>, release: boolean) => {
    if (!dragging) return;
    try {
      e.currentTarget.releasePointerCapture?.(e.pointerId);
    } catch {
      /* already released */
    }
    cancelAnimationFrame(raf.current);
    raf.current = 0;
    // a cancel may report no position: only a release picks the final value
    if (release) pick(e.clientY);
    setDragging(false);
    setSay((n) => n + 1);
  };
  const onKeyDown = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (e.key !== 'ArrowUp' && e.key !== 'ArrowDown') return;
    e.preventDefault();
    negRef.current.nudge(kind, e.key === 'ArrowUp' ? 1 : -1);
  };
  const onKeyUp = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (e.key === 'ArrowUp' || e.key === 'ArrowDown') setSay((n) => n + 1);
  };

  return (
    <button
      type="button"
      className={'drag ' + kind + (dragging ? ' dragging' : '')}
      id={'drag-' + kind}
      data-drag={kind}
      style={{ top: pc(yp(Number(price))) }}
      aria-label={`${NAME[kind]} at ${price}. Drag, or use the up and down arrow keys, to change it.`}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={(e) => end(e, true)}
      onPointerCancel={(e) => end(e, false)}
      onKeyDown={onKeyDown}
      onKeyUp={onKeyUp}
    >
      <svg width="10" height="12" viewBox="0 0 10 12" aria-hidden="true">
        <path d="M5 1L1.5 4.5h7zM5 11L1.5 7.5h7z" fill="currentColor" />
      </svg>
      {NAME[kind]}
    </button>
  );
}
