/** The typed client, and the mock layer behaviour both web agents rely on. */
import { ApiError, api, isUnauthorized, resetClient } from '../../api/client';
import vectors from '../../../../../contracts/test-vectors/earnings-session.json';
import type { Mock } from '../../mocks';
import { useMock } from '../helpers/app';
import { renderHook, waitFor } from '@testing-library/react';
import { createElement, type ReactNode } from 'react';
import { PENDING_TTL_MS } from '../../api/client';
import { PAUSE_REASON, RESUME_REASON, useActions } from '../../state/actions';
import { StoreProvider, useStore } from '../../state/store';

/** `useActions()` inside a store that has read `/v1/me` (so both account ids are known). */
async function loadedActions() {
  const wrapper = ({ children }: { children: ReactNode }) => createElement(StoreProvider, { keys: ['me'], children });
  const { result } = renderHook(() => ({ actions: useActions(), store: useStore() }), { wrapper });
  await waitFor(() => expect(result.current.store.accountIds.paper).toBeDefined());
  return () => result.current.actions;
}

const ACCOUNT = '00000000-0000-4000-8000-000000000002';
let mock: Mock;
beforeEach(() => {
  mock = useMock();
});

describe('client', () => {
  test('builds path, query, headers and body; sends the session cookie', async () => {
    const spy = vi.spyOn(globalThis, 'fetch');
    await api.getEquityHistory({ accountId: ACCOUNT, range: '1W' });
    const [url, init] = spy.mock.calls[0]!;
    expect(url).toBe(`/v1/accounts/${ACCOUNT}/equity-history?range=1W`);
    expect(init).toMatchObject({ method: 'GET', credentials: 'same-origin' });
    spy.mockRestore();
  });

  test('a retry after a network failure reuses the idempotency key; success retires it', async () => {
    const call = () => api.pauseAccount({ accountId: ACCOUNT }, { reason: 'x' });
    mock.failNetwork('pauseAccount');
    await expect(call()).rejects.toMatchObject({ status: 0, code: 'UNAVAILABLE' });
    await call();
    await call();
    const keys = mock.calls.map((c) => c.headers['idempotency-key']);
    expect(keys[0]).toMatch(/^[0-9a-f-]{36}$/);
    expect(keys[1]).toBe(keys[0]);
    expect(keys[2]).not.toBe(keys[1]);
  });

  test('a 5xx keeps the key, a 4xx retires it, an explicit key wins', async () => {
    const call = (key?: string) => api.resumeAccount({ accountId: ACCOUNT }, { reason: 'x' }, { idempotencyKey: key });
    mock.failNext('resumeAccount', 503, 'UNAVAILABLE', 'busy');
    await call().catch(() => {});
    mock.failNext('resumeAccount', 409, 'CONFLICT', 'no');
    await call().catch(() => {});
    await call();
    await call('explicit-key-1');
    const keys = mock.calls.map((c) => c.headers['idempotency-key']);
    expect(keys[1]).toBe(keys[0]);
    expect(keys[2]).not.toBe(keys[1]);
    expect(keys[3]).toBe('explicit-key-1');
  });

  test('R5-4: an unknown outcome is retried with its key only for a short while; a later identical action is a new request', async () => {
    const now = vi.spyOn(Date, 'now');
    let t = 1_000_000;
    now.mockImplementation(() => t);
    try {
      const call = () => api.pauseAccount({ accountId: ACCOUNT }, { reason: 'x' });
      mock.failNext('pauseAccount', 503, 'UNAVAILABLE', 'busy');
      await call().catch(() => {});
      t += PENDING_TTL_MS + 1;
      await call();
      const keys = mock.calls.map((c) => c.headers['idempotency-key']);
      expect(keys).toHaveLength(2);
      expect(keys[1]).not.toBe(keys[0]);
    } finally {
      now.mockRestore();
    }
  });

  test('R5-4: pause and cancel-working from the desk send a fresh key per gesture, even after an unknown outcome', async () => {
    const actions = await loadedActions();
    mock.failNext('cancelWorkingOrders', 503, 'UNAVAILABLE', 'busy');
    await actions().cancelWorking('paper').catch(() => {});
    await actions().cancelWorking('paper');
    const keys = mock.calls.filter((c) => c.operation === 'cancelWorkingOrders').map((c) => c.headers['idempotency-key']);
    expect(keys).toHaveLength(2);
    expect(keys[1]).not.toBe(keys[0]);
  });

  test('R5-3: pause and resume of a book always send {reason}', async () => {
    const actions = await loadedActions();
    await actions().setEntriesPaused(true, 'paper');
    await actions().setEntriesPaused(false, 'paper');
    const bodies = mock.calls.filter((c) => c.operation === 'pauseAccount' || c.operation === 'resumeAccount').map((c) => c.body);
    expect(bodies).toEqual([{ reason: PAUSE_REASON }, { reason: RESUME_REASON }]);
  });

  test('parses the Error shape', async () => {
    mock.failNext('putPreferences', 422, 'VALIDATION', 'Bad name', {
      violations: [{ field: 'workspace_name', message: 'too long' }],
      current: { a: 1 },
    });
    const error = await api.putPreferences({}, {} as never).catch((e) => e);
    expect(error).toBeInstanceOf(ApiError);
    expect(error).toMatchObject({
      status: 422,
      code: 'VALIDATION',
      message: 'Bad name',
      violations: [{ field: 'workspace_name', message: 'too long' }],
      current: { a: 1 },
    });
  });

  test('after a 401 nothing else is requested until reload', async () => {
    mock.failNext('getMe', 401, 'UNAUTHENTICATED', 'Not signed in');
    await expect(api.getMe({})).rejects.toMatchObject({ status: 401 });
    expect(isUnauthorized()).toBe(true);
    await expect(api.getPreferences({})).rejects.toMatchObject({ status: 401 });
    expect(mock.calls).toHaveLength(1);
    resetClient();
    await api.getPreferences({});
    expect(mock.calls).toHaveLength(2);
  });
});

// RETIRED: the 'mock layer' cases pinned the Vector-era (legacy engine) tape, receipts and equity series.
// The Ennead mock server is covered by src/__tests__/data/book-admin.test.ts and paper-flow.test.ts.
