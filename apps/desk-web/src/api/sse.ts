/** Owner: F2. Run event stream with sequence-gap detection and gap fill. */
import { api, ApiError, isUnauthorized, onAuthChange, readsCoolUntil, type Schemas } from './client';

export type RunEvent = Schemas['RunSnapshot']['events'][number];

export interface RunStreamHandlers {
  /** trace events, each exactly once, in strictly increasing `seq` order */
  onEvent: (event: RunEvent) => void;
  onClock: (clock: Schemas['RunClock']) => void;
  onRun: (run: Schemas['Run']) => void;
  onConnection: (connected: boolean) => void;
  /** the gap can no longer be filled: reload the snapshot and open a new stream */
  onReset: () => void;
  /** the server ended the stream (a terminal run silent for a while): a watcher whose subject is not final reads it again */
  onEnd?: () => void;
}

export interface RunStream {
  close: () => void;
}

const RETRY_MS = 3000;
/** a reconnect waits out the server's rate limit (a 429's Retry-After) as every other read does */
const retryDelay = (): number => Math.max(RETRY_MS, readsCoolUntil() - Date.now());
const CLOSED = 2;
/** the server's reconnect hint after an `end` event (a terminal run silent for a while); the same as its `retry:` */
const END_RETRY_MS = 300_000;

/**
 * `environment` pins the stream to one book: the server answers 404 for a run of the other book, so a stale
 * stream can never mix paper and live events.
 */
export function openRunStream(
  runId: string,
  after: number,
  handlers: RunStreamHandlers,
  environment?: 'paper' | 'live',
): RunStream {
  let last = after;
  let closed = false;
  let filling = false;
  let source: EventSource | undefined;
  /** the server said `end`: its closing of the connection is not a failure, and nothing reconnects before the hint */
  let ended = false;
  /** consecutive reopens that never reached `open` (a 429 of the stream cap, a 5xx): each waits twice as long, to 60 s */
  let failures = 0;
  let reopen: ReturnType<typeof setTimeout> | undefined;
  let refill: ReturnType<typeof setTimeout> | undefined;
  /** events received ahead of a gap, by sequence */
  const ahead = new Map<number, RunEvent>();

  const apply = (event: RunEvent) => {
    if (event.seq <= last) return;
    last = event.seq;
    handlers.onEvent(event);
  };

  const drain = () => {
    for (let next = ahead.get(last + 1); next; next = ahead.get(last + 1)) {
      ahead.delete(next.seq);
      apply(next);
    }
    for (const seq of ahead.keys()) if (seq <= last) ahead.delete(seq);
  };

  const fill = async () => {
    if (filling || closed) return;
    filling = true;
    clearTimeout(refill);
    try {
      const page = (await api.streamRunEvents({ runId, format: 'json', after: last, ...(environment ? { environment } : {}) } as Parameters<typeof api.streamRunEvents>[0])) as unknown as {
        items: RunEvent[];
      };
      if (closed) return;
      page.items.forEach(apply);
      drain();
      handlers.onConnection(true);
      if (ahead.size) refill = setTimeout(fill, RETRY_MS);
    } catch (error) {
      if (closed) return;
      // signed out (R5-12): an EventSource cannot see the 401, the JSON read can; stop for good
      if (error instanceof ApiError && error.status === 401) {
        close();
        handlers.onConnection(false);
        return;
      }
      if (error instanceof ApiError && error.status === 410) {
        close();
        handlers.onReset();
        return;
      }
      handlers.onConnection(false);
      refill = setTimeout(fill, retryDelay());
    } finally {
      filling = false;
    }
  };

  const listen = <T>(type: string, handle: (data: T) => void) =>
    source!.addEventListener(type, (message) => {
      if (!closed) handle(JSON.parse((message as MessageEvent<string>).data) as T);
    });

  const connect = () => {
    source = new EventSource(
      `/v1/runs/${encodeURIComponent(runId)}/events?after=${last}${environment ? `&environment=${environment}` : ''}`,
    );
    source.onopen = () => {
      failures = 0;
      handlers.onConnection(true);
    };
    source.onerror = () => {
      if (closed || ended) return;
      handlers.onConnection(false);
      if (isUnauthorized()) return close();
      // the browser retries by itself unless it has given up on the stream (any non-200 answer, a 401 included)
      if (source!.readyState === CLOSED) {
        clearTimeout(reopen);
        reopen = setTimeout(() => {
          if (closed || isUnauthorized()) return close();
          connect();
          // the JSON read sees the status the EventSource hides: a 401 stops the stream (see `fill`)
          void fill();
        }, Math.min(retryDelay() * 2 ** Math.min(failures++, 5), 60_000));
      }
    };
    // a terminal run that stayed silent: the server ends the stream and asks the client to stay away. Close the source
    // (so the browser does not reconnect by itself, and no error is raised), listen again once after the hint: a fee or
    // invoice booked much later still publishes a receipt revision
    source.addEventListener('end', () => {
      if (closed) return;
      ended = true;
      source?.close();
      handlers.onEnd?.();
      clearTimeout(reopen);
      reopen = setTimeout(() => {
        if (closed || isUnauthorized()) return;
        ended = false;
        connect();
      }, END_RETRY_MS);
    });
    listen<RunEvent>('trace', (event) => {
      if (event.seq <= last) return;
      if (event.seq > last + 1 || filling) {
        ahead.set(event.seq, event);
        void fill();
      } else {
        apply(event);
        drain();
      }
    });
    listen<Schemas['RunClock']>('clock', handlers.onClock);
    listen<Schemas['Run']>('run', handlers.onRun);
  };

  // a 401 anywhere in the app signs the tab out: no stream keeps retrying after that
  const offAuth = onAuthChange(() => {
    if (isUnauthorized()) close();
  });

  function close() {
    closed = true;
    offAuth();
    clearTimeout(reopen);
    clearTimeout(refill);
    source?.close();
  }

  if (typeof EventSource === 'function') connect();
  return { close };
}
