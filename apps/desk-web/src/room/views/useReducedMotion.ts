/** `prefers-reduced-motion: reduce`, following changes. False where matchMedia is missing (jsdom). */
import { useEffect, useState } from 'react';

const QUERY = '(prefers-reduced-motion: reduce)';
const read = (): boolean => typeof window !== 'undefined' && typeof window.matchMedia === 'function' && !!window.matchMedia(QUERY)?.matches;

export function useReducedMotion(): boolean {
  const [still, setStill] = useState(read);
  useEffect(() => {
    if (typeof window.matchMedia !== 'function') return;
    const mq = window.matchMedia(QUERY);
    if (!mq || typeof mq.addEventListener !== 'function') return;
    const on = () => setStill(!!mq.matches);
    mq.addEventListener('change', on);
    return () => mq.removeEventListener('change', on);
  }, []);
  return still;
}
