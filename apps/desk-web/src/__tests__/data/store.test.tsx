import { act, renderHook, waitFor } from '@testing-library/react';
import type { ReactNode } from 'react';
import { describe, expect, it } from 'vitest';
import { api } from '../../api/client';
import { useBookData } from '../../state/book';
import { useEquityHistory, useLoad } from '../../state/hooks';
import { ENNEAD_KEYS, StoreProvider, useStore } from '../../state/store';
import { ids, useEnnead } from './helpers';

import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

const vectors = JSON.parse(readFileSync(resolve(__dirname, '../../../../../contracts/test-vectors/live-access.json'), 'utf8')) as { messages: Record<string, string> };
const MSG = vectors.messages;


const wrapper = ({ children }: { children: ReactNode }) => <StoreProvider keys={ENNEAD_KEYS}>{children}</StoreProvider>;

async function ready() {
  const view = renderHook(() => ({ store: useStore(), book: useBookData() }), { wrapper });
  await waitFor(() => expect(view.result.current.store.summary).toBeDefined());
  await waitFor(() => expect(view.result.current.store.liveAccess).toBeDefined());
  return view;
}

describe('store: both books', () => {
  it('reads the paper book first, keyed per account', async () => {
    useEnnead();
    const { result } = await ready();
    const { store, book } = result.current;
    expect(store.mode).toBe('paper');
    expect(store.accountId).toBe(ids.paper);
    expect(store.accountIds).toEqual({ paper: ids.paper, live: ids.live });
    expect(store.runs?.map((r) => r.display_id)).toEqual(['R-1042']);
    expect(store.summary).toMatchObject({ cash: '25884.60', environment: 'paper' });
    expect(store.mandates?.[0]!.name).toBe('Event-driven equities');
    expect(store.errors).toEqual({});
    expect(book).toMatchObject({ env: 'paper', liveReady: false, locked: false });
    expect(book.accounts.live).toMatchObject({ enabled: false, readable: true });
    expect(book.liveAccess?.steps).toHaveLength(5);
  });

  it('switching to the locked live book reads its own runs, mandates and orders', async () => {
    useEnnead();
    const { result } = await ready();
    act(() => result.current.book.setEnv('live'));
    await waitFor(() => expect(result.current.store.summary?.environment).toBe('live'));
    const { store, book } = result.current;
    expect(store.mode).toBe('live');
    expect(store.accountId).toBe(ids.live);
    await waitFor(() => expect(result.current.store.runs).toBeDefined());
    expect(result.current.store.runs?.map((r) => r.display_id)).toEqual(['L-2001']);
    expect(result.current.store.mandates?.map((m) => m.name)).toEqual(['Live · event-driven equities']);
    expect(result.current.store.summary).toMatchObject({ cash: '5000.00' });
    expect(book).toMatchObject({ env: 'live', locked: true, liveReady: false });
    expect(book.blockedReason).toBe(MSG.no_connection);
    // switching back shows the paper data again, from its own partition
    act(() => result.current.book.setEnv('paper'));
    await waitFor(() => expect(result.current.store.summary?.environment).toBe('paper'));
    expect(result.current.store.runs?.map((r) => r.display_id)).toEqual(['R-1042']);
  });

  it('byBook exposes both books at once and refetch(keys, env) loads the other one', async () => {
    useEnnead();
    const { result } = await ready();
    expect(result.current.store.byBook.live.runs).toBeUndefined();
    await act(() => result.current.store.refetch(['runs', 'summary', 'orders', 'guards', 'performance'], 'live'));
    const { byBook } = result.current.store;
    expect(byBook.live.runs?.map((r) => r.display_id)).toEqual(['L-2001']);
    expect(byBook.paper.runs?.map((r) => r.display_id)).toEqual(['R-1042']);
    expect(byBook.live.summary?.cash).toBe('5000.00');
    expect(byBook.paper.summary?.cash).toBe('25884.60');
    expect(byBook.live.guards).toMatchObject({ uncovered: true, daily_loss: true });
    expect(byBook.paper.guards).toMatchObject({ uncovered: true });
    expect(byBook.live.orders?.items).toEqual([]);
    expect(byBook.live.performance?.closed_trades).toBe(0);
    // the book on screen did not change
    expect(result.current.store.mode).toBe('paper');
    expect(result.current.store.runs?.[0]!.display_id).toBe('R-1042');
  });

  it('live access is tenant-wide: it follows an unlock without a book switch', async () => {
    const mock = useEnnead();
    const { result } = await ready();
    const run = (await api.listRuns({ accountId: ids.paper })).items[0]!;
    await api.approveDecision({ decisionId: run.decision_id! }, {} as never);
    mock.advance(23);
    const { apiX } = await import('../../api/client');
    await apiX.putLiveAccessBroker({ broker: 'Alpaca', alias: 'Main', ref: 'vault:broker/main' });
    await apiX.putLiveAccessLimits({ capital: '2050.00', planned_loss: '25.00', stress_limit: '55.00', daily_loss: '100.00' });
    await apiX.putLiveAccessAuthority({ authority: 'review', expiry: 'session' });
    await apiX.unlockLiveAccess();
    await act(() => result.current.store.refetch(['me', 'liveAccess']));
    expect(result.current.book.liveReady).toBe(true);
    expect(result.current.book.accounts.live).toMatchObject({ enabled: true });
    expect(result.current.store.liveAccess?.steps[1]).toMatchObject({ closed_trades: 1, net: '26.40' });
  });

  it('useLoad fetches what a screen needs, once', async () => {
    const mock = useEnnead();
    const view = renderHook(() => ({ store: useStore(), load: useLoad(['catalog', 'presets', 'routingSummary']) }), {
      wrapper: ({ children }: { children: ReactNode }) => <StoreProvider>{children}</StoreProvider>,
    });
    await waitFor(() => expect(view.result.current.load.loading).toBe(false));
    expect(view.result.current.store.catalog).toHaveLength(9);
    expect(view.result.current.store.presets?.map((p) => p.key)).toEqual(['balanced', 'frugal', 'deep']);
    expect(view.result.current.store.routingSummary).toMatchObject({ staged: 0 });
    expect(mock.calls.filter((c) => c.operation === 'listModelCatalog')).toHaveLength(1);
  });

  it('useEquityHistory follows range and anchor', async () => {
    useEnnead();
    const { result } = renderHook(
      ({ range, anchor }: { range: '1W' | '1M'; anchor?: number }) => ({ store: useStore(), eq: useEquityHistory(range, anchor) }),
      { wrapper: ({ children }: { children: ReactNode }) => <StoreProvider keys={ENNEAD_KEYS}>{children}</StoreProvider>, initialProps: { range: '1W', anchor: undefined } },
    );
    await waitFor(() => expect(result.current.eq.data?.points).toHaveLength(7));
    // the default anchor is the first point, so the change against it always comes back
    expect(result.current.eq.data?.anchor).toMatchObject({ index: 0 });
    expect(result.current.eq.data?.anchor?.change).toMatch(/^-?\d+\.\d{2}$/);
  });
});
