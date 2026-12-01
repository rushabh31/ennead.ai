/**
 * Measures the Crew cards and routes the links (`routeCrew`). All reads happen in one pass inside a layout effect, and
 * state is set only when the rounded geometry changed, so writing the absolutely positioned SVG never loops.
 * Re-measures on edges/selection changes, on a ResizeObserver over `#cflow` and every `.cnode` (one frame), and once
 * when fonts are ready.
 *
 * Phones (Ennead_8 addendum #8): at ≤760px the stylesheet hides `svg.clinks`. Each pass checks it first and, while it
 * is `display:none`, reads no rect and draws nothing; the observer stays attached so a wider viewport re-measures.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { EMPTY_GEOMETRY, geometryKey, routeCrew, type CrewEdge, type CrewGeometry, type NodeRect } from './crewRoute';
import { useReducedMotion } from './useReducedMotion';

export function useCrewLinks(flowRef: RefObject<HTMLElement | null>, edges: readonly CrewEdge[], sel: number | null): CrewGeometry {
  const still = useReducedMotion();
  const [geo, setGeo] = useState<CrewGeometry>(EMPTY_GEOMETRY);
  const lastKey = useRef(geometryKey(EMPTY_GEOMETRY));
  const input = useRef({ edges, sel, still });
  input.current = { edges, sel, still };

  const measure = useCallback(() => {
    const box = flowRef.current;
    if (!box) return;
    const apply = (g: CrewGeometry) => {
      const k = geometryKey(g);
      if (k === lastKey.current) return;
      lastKey.current = k;
      setGeo(g);
    };
    const svg = box.querySelector('svg.clinks');
    if (!svg || window.getComputedStyle(svg).display === 'none') {
      apply(EMPTY_GEOMETRY);
      return;
    }
    const B = box.getBoundingClientRect();
    const W = box.offsetWidth,
      H = box.offsetHeight;
    const rects: Record<string, NodeRect> = {};
    box.querySelectorAll<HTMLElement>('[data-node]').forEach((el) => {
      const b = el.getBoundingClientRect();
      rects[el.dataset.node!] = {
        l: b.left - B.left,
        r: b.right - B.left,
        t: b.top - B.top,
        b: b.bottom - B.top,
        cx: (b.left + b.right) / 2 - B.left,
        cy: (b.top + b.bottom) / 2 - B.top,
      };
    });
    const { edges: e, sel: s, still: st } = input.current;
    apply(routeCrew({ W, H, rects, edges: e, sel: s, still: st }));
  }, [flowRef]);

  const edgesKey = edges.map((e) => e.a + '>' + e.b + ':' + e.bar + (e.tension ? 't' : '') + (e.isNew ? 'n' : '')).join(',');
  useLayoutEffect(() => {
    measure();
  }, [measure, edgesKey, sel, still]);

  useEffect(() => {
    const box = flowRef.current;
    if (!box) return;
    let frame = 0;
    const schedule = () => {
      if (frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        measure();
      });
    };
    let ro: ResizeObserver | null = null;
    if (typeof ResizeObserver !== 'undefined') {
      ro = new ResizeObserver(schedule);
      ro.observe(box);
      box.querySelectorAll('.cnode').forEach((el) => ro!.observe(el));
    }
    let alive = true;
    document.fonts?.ready?.then(() => alive && schedule());
    return () => {
      alive = false;
      if (frame) cancelAnimationFrame(frame);
      ro?.disconnect();
    };
  }, [flowRef, measure]);

  return geo;
}
