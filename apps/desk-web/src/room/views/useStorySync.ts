/**
 * Story scroll sync (reference `storySync`): the step crossing a line at 45% of the viewport becomes the active one.
 * One IntersectionObserver with a zero-height root margin band replaces the reference's per-frame rect reads. Below
 * 1100px the sticky chart pin covers that line, so the band moves under the pin. A click selects and scrolls the
 * step to the centre; observer updates are ignored until the scroll ends so the smooth scroll does not walk the
 * selection. Without IntersectionObserver (jsdom) only clicks and focus select.
 */
import { useCallback, useEffect, useRef, type RefObject } from 'react';
import { useReducedMotion } from './useReducedMotion';

const SCROLL_HOLD_MS = 700;

export function useStorySync(
  listRef: RefObject<HTMLElement | null>,
  pinRef: RefObject<HTMLElement | null>,
  onActive: (id: number) => void,
  /** changes whenever the set of steps changes (the observer is rebuilt) */
  stepsKey: string,
): { select: (el: HTMLElement) => void } {
  const still = useReducedMotion();
  const cb = useRef(onActive);
  cb.current = onActive;
  const holdUntil = useRef(0);

  useEffect(() => {
    const list = listRef.current;
    if (!list || typeof IntersectionObserver === 'undefined') return;
    let io: IntersectionObserver | null = null;
    const build = () => {
      io?.disconnect();
      const vh = window.innerHeight || 800;
      const pin = pinRef.current;
      const narrow = (window.innerWidth || 1440) <= 1100;
      const pinBottom = narrow && pin ? pin.getBoundingClientRect().bottom : 0;
      const top = Math.min(vh - 1, Math.max(vh * 0.45, pinBottom + 16));
      io = new IntersectionObserver(
        (entries) => {
          if (Date.now() < holdUntil.current) return;
          const hit = entries.find((e) => e.isIntersecting);
          if (hit) cb.current(Number((hit.target as HTMLElement).dataset.sid));
        },
        { rootMargin: `${-Math.round(top)}px 0px ${-Math.round(vh - top)}px 0px`, threshold: 0 },
      );
      list.querySelectorAll('.sstep').forEach((el) => io!.observe(el));
    };
    build();
    let ro: ResizeObserver | null = null;
    if (typeof ResizeObserver !== 'undefined' && pinRef.current) {
      ro = new ResizeObserver(() => build());
      ro.observe(pinRef.current);
    }
    window.addEventListener('resize', build);
    return () => {
      io?.disconnect();
      ro?.disconnect();
      window.removeEventListener('resize', build);
    };
  }, [listRef, pinRef, stepsKey]);

  const select = useCallback(
    (el: HTMLElement) => {
      holdUntil.current = Date.now() + SCROLL_HOLD_MS;
      const release = () => {
        holdUntil.current = 0;
        window.removeEventListener('scrollend', release);
      };
      window.addEventListener('scrollend', release, { once: true });
      el.scrollIntoView?.({ block: 'center', behavior: still ? 'auto' : 'smooth' });
    },
    [still],
  );

  return { select };
}
