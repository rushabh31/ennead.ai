/**
 * FIX4-RATE follow-up: the run's event stream invalidates the shared cache wherever the person is. A fill, an order, an
 * exit or a status change makes the summary and the journal stale at once; what is on screen is re-read without
 * waiting for a poll, and a figure that is stale is never shown as current. Correct by construction, not by timing.
 */
import { act, render, waitFor } from '@testing-library/react';
import { useState } from 'react';
import { describe, expect, it } from 'vitest';
import { resetClient } from '../../api/client';
import { createMock, installMock } from '../../mocks';
import { resetRunStatus, useRun } from '../../room/useRun';
import { StoreProvider, useStore, type Store } from '../../state/store';
import { SHELL_KEYS } from '../../state/routeKeys';
import { pass, startApp } from '../helpers/budget';

/** The text of a column of the first journal row on Positions & orders. */
function cell(header: string): string | undefined {
  const table = document.querySelector('#main table');
  if (!table) return undefined;
  const at = [...table.querySelectorAll('thead th')].findIndex((th) => th.textContent === header);
  return at < 0 ? undefined : (table.querySelectorAll('tbody tr')[0]?.querySelectorAll('td')[at]?.textContent ?? undefined);
}

describe('stream invalidation', () => {
  it('a fill re-reads the journal on Positions & orders at once, with the Room never mounted', async () => {
    const s = await startApp(
      'orders',
      (m) => {
        m.approveSeed();
        // one bar every 6.25 s: polls (10 s while moving) cannot explain a refresh within a second
        (m.world!.find(m.seedRunId) as { speed: number }).speed = 0.2;
      },
      { autoPace: true },
    );
    await pass(1000);
    const run = s.mock.world!.find(s.mock.seedRunId) as { status: string };
    for (let t = 0; t < 20_000 && run.status !== 'Open'; t += 50) await pass(50, 50);
    expect(run.status).toBe('Open');
    s.mark();
    // within a second of the fill that completed the entry: the journal was read again and shows the server's state
    await pass(1000, 50);
    expect(s.since().some((c) => c.operation === 'listOrders')).toBe(true);
    expect(cell('Order state')).toContain('Open');
    expect(cell('Held')).toBe('40');
    s.dispose();
  }, 60_000);

  it('the feed stopping right after a fill still leaves the journal invalidated and the summary re-read', async () => {
    // a page load starts with no status seen (module state the previous test left would read as a status change)
    resetRunStatus();
    resetClient();
    const mock = createMock({ engine: 'ennead' });
    const undo = installMock(mock);
    let store!: Store;
    let hide!: () => void;
    function Probe() {
      store = useStore();
      return null;
    }
    function Follower({ runId }: { runId: string }) {
      useRun(runId, true, 0, { passive: true });
      return null;
    }
    function Harness() {
      const [on, setOn] = useState(true);
      hide = () => setOn(false);
      return (
        <>
          <Probe />
          {on ? <Follower runId={mock.seedRunId} /> : null}
        </>
      );
    }
    try {
      render(
        <StoreProvider keys={[...SHELL_KEYS, 'orders']}>
          <Harness />
        </StoreProvider>,
      );
      await act(() => new Promise((done) => setTimeout(done, 100)));
      expect(store.orders).toBeDefined();
      const before = mock.calls.length;
      await act(async () => {
        mock.approveSeed(); // to bar 11: Accepted, the entry order goes out
        mock.advance(12); // the first fill
      });
      // leave at once: the feed stops with the last subscriber. It holds no timer for this: the store invalidated the
      // keys when the event arrived and re-reads the summary itself
      act(() => hide());
      await act(() => new Promise((done) => setTimeout(done, 100)));
      const after = mock.calls.slice(before).map((c) => c.operation);
      expect(after).toContain('getAccountSummary');
      // not on screen: not read, but marked stale, so the next screen that shows it reads before showing figures
      expect(store.refreshing?.orders).toBe(true);
      await act(() => store.ensure!(['orders']));
      expect(store.refreshing?.orders).toBeUndefined();
      expect(mock.calls.at(-1)?.operation).toBe('listOrders');
    } finally {
      undo();
    }
  });
});

describe('receipt.published invalidates the receipts', () => {
  it('the archive moves from the provisional figure and pill to the final ones, with the Room never mounted and no poll', async () => {
    const { renderApp, settled } = await import('../helpers/app');
    resetRunStatus();
    const mock = createMock({ engine: 'ennead' });
    mock.finishRun('Closed');
    const run = mock.world!.find(mock.seedRunId);
    run.receiptPending = true;
    await renderApp('receipts', mock);
    const row = () => [...document.querySelectorAll('#main tbody tr')].find((tr) => tr.textContent?.startsWith(run.id))!;
    const provisional = row().textContent!;
    expect(provisional).toMatch(/Provisional/i);
    const before = mock.calls.length;
    // the pending invoice is booked: revision 2 is published on the run's stream
    await act(async () => mock.world!.publishReceipt(run));
    // the re-read comes at once, or at the end of the 2 s coalescing window when the receipts were invalidated just
    // before (the stream's replay of the run's history at mount); meanwhile the row is not shown as current
    await waitFor(() => expect(row()?.textContent ?? '').not.toMatch(/Provisional/i), { timeout: 3_500 });
    await settled(mock);
    const after = mock.calls.slice(before).map((c) => c.operation);
    expect(after).toContain('listReceipts');
    // no poll ran: only what the event invalidated was read
    expect(after.every((op) => ['listReceipts', 'listOrders', 'getAccountSummary', 'getPerformance', 'listRuns'].includes(op))).toBe(true);
    const final = row().textContent!;
    expect(final).not.toMatch(/Provisional/i);
    expect(final).not.toBe(provisional);
  });
});

describe('a burst of run events is coalesced per key', () => {
  it('10 fill and order events within 1 s read orders and summary at most twice each, ending on the last state', async () => {
    resetRunStatus();
    resetClient();
    const mock = createMock({ engine: 'ennead' });
    const undo = installMock(mock);
    let store!: Store;
    function Probe() {
      store = useStore();
      // Positions & orders is on screen: `orders` is shown (the summary is the chrome's)
      const { watch } = store;
      useState(() => watch?.(['orders']));
      return null;
    }
    const wait = (ms: number) => act(() => new Promise((done) => setTimeout(done, ms)));
    try {
      render(
        <StoreProvider keys={[...SHELL_KEYS, 'orders']}>
          <Probe />
        </StoreProvider>,
      );
      await wait(150);
      expect(store.orders).toBeDefined();
      mock.approveSeed(); // bar 11: the entry order is accepted
      const before = mock.calls.length;
      // ten events in one second, as a trade's lifecycle emits them; the run turns Open (40 held) with the last one
      for (let i = 0; i < 10; i++) {
        if (i === 5) mock.advance(12); // the first fill: 16 held
        if (i === 9) mock.advance(13); // the entry completes: 40 held, Open
        void store.invalidate!(['orders', 'summary']);
        await wait(100);
      }
      const lastEventAt = Date.now();
      // the staleness mark is immediate: the journal is not presented as current while a re-read is due
      expect(store.refreshing?.orders).toBe(true);
      await wait(2_300);
      const reads = (op: string) => mock.calls.slice(before).filter((c) => c.operation === op).length;
      expect(reads('listOrders')).toBeLessThanOrEqual(2);
      expect(reads('getAccountSummary')).toBeLessThanOrEqual(2);
      // the last event's state, within the window after it
      expect(Date.now() - lastEventAt).toBeLessThan(2_600);
      expect(store.refreshing?.orders).toBeUndefined();
      const row = store.orders!.items.find((x) => x.run_id === mock.seedRunId)!;
      expect(row.status).toBe('Open');
      expect(row.shares_held).toBe(40);
    } finally {
      undo();
    }
  });
});
