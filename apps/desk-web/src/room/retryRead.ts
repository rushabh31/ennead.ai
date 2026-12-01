/**
 * A one-off read that a single passing failure must not strand (the approve outcome probe, the receipt): a 429 is
 * tried again once the client's cool-down has passed (the client holds every read until Retry-After, plus jitter),
 * an unreachable server or a 5xx after `RETRY_MS`. Any other failure is returned at once.
 */
import { readsCoolUntil } from '../api/client';
import { isTransient, RETRY_MS } from '../state/reads';

const wait = (ms: number) => new Promise<void>((done) => setTimeout(done, Math.max(0, ms)));

/** `onRetry` hears each passing failure that will be tried again, so a screen can say so meanwhile. */
export async function retryRead<T>(
  read: () => Promise<T>,
  tries = 3,
  alive: () => boolean = () => true,
  onRetry?: (error: unknown) => void,
): Promise<T> {
  for (let i = 1; ; i++) {
    try {
      return await read();
    } catch (error) {
      if (i >= tries || !isTransient(error) || !alive()) throw error;
      onRetry?.(error);
      const limited = (error as { status?: unknown }).status === 429;
      await wait(limited ? readsCoolUntil() - Date.now() + 250 : RETRY_MS);
      if (!alive()) throw error;
    }
  }
}
