/**
 * Wall-clock decision countdown (R5-11): a Market decision expires 60 s after it waits for you, on the server's clock.
 * Time arithmetic only (milliseconds), never money. `skewMs` is server time minus this tab's time at the last read.
 */
import { useEffect, useState } from 'react';

/** seconds left until `expiresAt` on the server's clock (never negative); null without an expiry */
export function secondsLeft(expiresAt: string | null | undefined, skewMs: number, now = Date.now()): number | null {
  if (!expiresAt) return null;
  const at = Date.parse(expiresAt);
  if (!Number.isFinite(at)) return null;
  return Math.max(0, Math.ceil((at - (now + skewMs)) / 1000));
}

/** "0:42", "1:00" */
export const mmss = (seconds: number): string => Math.floor(seconds / 60) + ':' + String(seconds % 60).padStart(2, '0');

/** Re-renders once a second while the countdown runs; null when there is nothing to count down. */
export function useCountdown(expiresAt: string | null | undefined, skewMs: number): number | null {
  const [now, setNow] = useState(() => Date.now());
  const left = secondsLeft(expiresAt, skewMs, now);
  const running = left !== null && left > 0;
  useEffect(() => {
    if (!running) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [running, expiresAt]);
  return left;
}
