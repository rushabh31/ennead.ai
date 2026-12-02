/** Owner: F1. In-memory stand-in for desk-api (fetch + SSE), for `VITE_MOCK=1` and for tests. */
import { routes, type OperationId } from '../api/client';
import { createDesk, Failure, type DeskOptions } from './desk';
import { createLimiter } from './ratelimit';

type AnyOperation = OperationId;

export interface MockCall {
  operation: AnyOperation;
  method: string;
  url: string;
  headers: Record<string, string>;
  body: unknown;
}

/**
 * `engine: 'ennead'` serves both books, live access, guards and routing (the dev server's default when
 * `autoPace` is set); `'legacy'` is the Vector-era single-account mock (default for tests that do not ask).
 */
export type MockOptions = DeskOptions & {
  /**
   * Enforce desk-api's per-tenant rate limit (./ratelimit.ts, the same numbers as services/desk-api/src/ratelimit.rs):
   * on for the mock dev server unless turned off, off by default for unit tests.
   */
  rateLimit?: boolean;
};

/** a refused request's Retry-After when a test queues a 429 without one */
const TEST_RETRY_AFTER_S = 5;

const json = (status: number, body: unknown, extra: Record<string, string> = {}) =>
  new Response(body === undefined ? null : JSON.stringify(body), {
    status: body === undefined ? 204 : status,
    headers: { 'Content-Type': 'application/json', ...(status === 429 ? { 'Retry-After': String(TEST_RETRY_AFTER_S) } : {}), ...extra },
  });

/** the success status of each operation that does not answer 200 (the contract's `responses`) */
const SUCCESS: Partial<Record<AnyOperation, number>> = {
  logout: 204,
  createMandate: 201,
  startRun: 202,
  requoteDecision: 201,
  requoteMarketRun: 201,
  cancelOrder: 202,
  cancelWorkingOrders: 202,
  executeFlatten: 202,
  startEvaluation: 202,
  createProvider: 201,
};

const allRoutes = routes as Record<AnyOperation, readonly [string, string, true?]>;
const patterns = (Object.entries(allRoutes) as [AnyOperation, readonly [string, string, true?]][]).map(([operation, [method, path]]) => ({
  operation,
  method,
  keys: [...path.matchAll(/\{(\w+)\}/g)].map((m) => m[1]!),
  regex: new RegExp('^' + path.replace(/\{\w+\}/g, '([^/]+)') + '$'),
  literals: path.split('/').filter((s) => !s.startsWith('{')).length,
}));
// literal segments win over parameters
patterns.sort((a, b) => b.literals - a.literals);

export function createMock(options: MockOptions = {}) {
  const desk = createDesk(options);
  const limiter = options.rateLimit ? createLimiter() : undefined;
  const calls: MockCall[] = [];
  const failures = new Map<AnyOperation, (Failure | 'network')[]>();
  const overrides = new Map<AnyOperation, (body: any) => any>();
  const holds = new Map<AnyOperation, Promise<void>>();
  /** failures answered after the handler ran: the request landed, its response was lost */
  const lost = new Map<AnyOperation, (Failure | 'network')[]>();
  let everything: Failure | undefined;
  let inFlight = 0;

  async function fetchMock(input: RequestInfo | URL, init: RequestInit = {}): Promise<Response> {
    const url = new URL(String(input instanceof Request ? input.url : input), 'http://localhost');
    const method = (init.method ?? 'GET').toUpperCase();
    const route = patterns.find((p) => p.method === method && p.regex.test(url.pathname));
    if (!route) return json(404, { code: 'NOT_FOUND', message: 'Unknown mock endpoint ' + url.pathname });
    const match = route.regex.exec(url.pathname)!;
    const params: Record<string, string> = Object.fromEntries(url.searchParams);
    route.keys.forEach((k, i) => (params[k] = decodeURIComponent(match[i + 1]!)));
    const headers = Object.fromEntries(Object.entries((init.headers ?? {}) as Record<string, string>).map(([k, v]) => [k.toLowerCase(), v]));
    const body = typeof init.body === 'string' ? JSON.parse(init.body) : undefined;
    const { operation } = route;
    calls.push({ operation, method, url: url.pathname + url.search, headers, body });
    const wait = limiter?.check(method, url.pathname, body) ?? 0;
    if (wait)
      return json(429, { code: 'RATE_LIMITED', message: 'Too many requests.', retry_class: 'safe' }, { 'Retry-After': String(wait) });
    inFlight++;
    try {
      await holds.get(operation);
      await Promise.resolve();
      const failure = everything ?? failures.get(operation)?.shift();
      if (failure === 'network') throw new TypeError('Failed to fetch');
      if (failure) return json(failure.status, failure.body);
      const result = desk.handle(operation, params, body, headers);
      const after = lost.get(operation)?.shift();
      if (after === 'network') throw new TypeError('Failed to fetch');
      if (after) return json(after.status, after.body);
      const override = overrides.get(operation);
      return json(SUCCESS[operation] ?? 200, override ? override(result) : result);
    } catch (error) {
      if (error instanceof Failure) return json(error.status, error.body);
      throw error;
    } finally {
      inFlight--;
    }
  }

  const queue = (operation: AnyOperation, f: Failure | 'network') =>
    failures.set(operation, [...(failures.get(operation) ?? []), f]);

  return {
    fetch: fetchMock as typeof fetch,
    EventSource: desk.EventSource as typeof EventSource,
    calls,
    /** requests not yet answered */
    pending: () => inFlight,
    handles: (operation: AnyOperation) => desk.handles(operation),
    /** the Ennead engine's world (state and rules), when that engine runs */
    world: desk.world,
    seedRunId: desk.seedRunId,
    /** move a run's simulated clock to `bar` (it stops where an approval is awaited) */
    advance: desk.advance,
    /** approve the seeded proposal, as the review dialog would */
    approveSeed: async () => desk.approveSeed(),
    /** drive the seeded run to a terminal state */
    finishRun: desk.finishRun,
    failNext(operation: AnyOperation, status: number, code: string, message: string, extra: object = {}) {
      queue(operation, new Failure(status, code, message, extra));
    },
    failNetwork: (operation: AnyOperation) => queue(operation, 'network'),
    /**
     * The next request of `operation` is applied, then its response is lost: a network failure (default) or the given
     * status (a 5xx from a proxy). Reproduces "the request may have landed".
     */
    loseResponse(operation: AnyOperation, status?: number) {
      lost.set(operation, [
        ...(lost.get(operation) ?? []),
        status === undefined ? 'network' : new Failure(status, 'UNAVAILABLE', 'The response was lost.'),
      ]);
    },
    failAll(status: number, code: string, message: string) {
      everything = new Failure(status, code, message);
    },
    /** rewrite every later response of an operation */
    override: (operation: AnyOperation, change: (body: any) => any) => void overrides.set(operation, change),
    /** delay an operation until the returned function is called */
    hold(operation: AnyOperation) {
      let release!: () => void;
      holds.set(operation, new Promise<void>((done) => (release = done)));
      return () => {
        holds.delete(operation);
        release();
      };
    },
    dispose: desk.dispose,
  };
}

export type Mock = ReturnType<typeof createMock>;

/** Replaces `fetch` and `EventSource`; returns the undo function. */
export function installMock(mock: Mock): () => void {
  const target = globalThis as unknown as { fetch: unknown; EventSource: unknown };
  const before = { fetch: target.fetch, EventSource: target.EventSource };
  target.fetch = mock.fetch;
  target.EventSource = mock.EventSource;
  return () => {
    mock.dispose();
    Object.assign(target, before);
  };
}
