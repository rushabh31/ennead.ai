/**
 * Request budget harness: renders the whole app on the Ennead mock under fake timers and counts the requests each
 * route makes over a simulated minute (the server's rate limit is per tenant per minute, services/desk-api/src/
 * ratelimit.rs). Used by the guard test `data/request-budget.test.tsx`.
 */
import { act, render } from '@testing-library/react';
import { StrictMode } from 'react';
import { vi } from 'vitest';
import App from '../../App';
import { resetClient } from '../../api/client';
import { createMock, installMock, type Mock } from '../../mocks';
import { resetUi } from '../../room/uiState';
import { resetRunStatus } from '../../room/useRun';
import { resetCapabilities } from '../../screens/agents/rules';
import { closeDialog } from '../../shell/dialog';
import { resetReads } from '../../state/reads';

/** "GET /v1/accounts/{accountId}/summary" style keys: the route shape, ids folded. */
export const routeOf = (call: Mock['calls'][number]): string => call.method + ' ' + call.operation;

export function tally(calls: Mock['calls']): Record<string, number> {
  const out: Record<string, number> = {};
  for (const c of calls) out[routeOf(c)] = (out[routeOf(c)] ?? 0) + 1;
  return Object.fromEntries(Object.entries(out).sort(([, a], [, b]) => b - a));
}

export const total = (counts: Record<string, number>): number => Object.values(counts).reduce((a, b) => a + b, 0);

/** Lets fake time pass in small steps so promise chains between timers run. */
export async function pass(ms: number, step = 250): Promise<void> {
  for (let t = 0; t < ms; t += step) await act(() => vi.advanceTimersByTimeAsync(Math.min(step, ms - t)));
}

export interface Session {
  mock: Mock;
  /** requests since the last `mark` */
  since: () => Mock['calls'];
  mark: () => void;
  go: (route: string) => Promise<void>;
  setVisible: (visible: boolean) => Promise<void>;
  dispose: () => void;
}

/** Starts the app on `route` with fake timers; `prepare` may change the mock world before the first render. */
export async function startApp(route: string, prepare?: (mock: Mock) => void, options: Parameters<typeof createMock>[0] = {}): Promise<Session> {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval', 'Date'] });
  vi.setSystemTime(new Date('2026-11-20T15:10:00Z'));
  resetClient();
  resetUi();
  resetReads();
  resetCapabilities();
  resetRunStatus();
  const mock = createMock({ engine: 'ennead', ...options });
  prepare?.(mock);
  const uninstall = installMock(mock);
  let visibility: DocumentVisibilityState = 'visible';
  Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => visibility });
  Object.defineProperty(document, 'hidden', { configurable: true, get: () => visibility === 'hidden' });
  history.replaceState(null, '', '/#' + route);
  // main.tsx renders in StrictMode: effects run twice in development, as on the dev server
  const view = render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
  let from = 0;
  return {
    mock,
    since: () => mock.calls.slice(from),
    mark: () => void (from = mock.calls.length),
    async go(next: string) {
      await act(async () => {
        history.replaceState(null, '', '/#' + next);
        window.dispatchEvent(new HashChangeEvent('hashchange'));
      });
      await pass(500);
    },
    async setVisible(visible: boolean) {
      visibility = visible ? 'visible' : 'hidden';
      await act(async () => void document.dispatchEvent(new Event('visibilitychange')));
      await pass(250);
    },
    dispose() {
      act(() => closeDialog());
      view.unmount();
      uninstall();
      delete (document as unknown as Record<string, unknown>).visibilityState;
      delete (document as unknown as Record<string, unknown>).hidden;
      vi.useRealTimers();
    },
  };
}
