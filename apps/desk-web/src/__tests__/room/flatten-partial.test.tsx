// @vitest-environment jsdom
/**
 * Flatten right after a fill (regression: room-book.spec.ts:15, :34). The store's journal read that follows run events
 * is coalesced, so its row can still be the pre-fill one (`shares_held: 0`). `openFlatten` reads the journal fresh
 * before deciding "Nothing to flatten.", so the Room, the Desk and Ask all open the review on the held shares.
 */
import { act, fireEvent, waitFor } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import type { Mock } from '../../mocks';
import { $, click, renderRoom, settled, tick } from './helpers';

/** the run moves to `bar` while every journal read answers the pre-fill row; `fresh()` lets the next read through */
async function staleAfterFill(bar: number) {
  let stale = true;
  const { mock } = await renderRoom({ prepare: (m) => m.world!.runs.forEach((r) => (r.paused = true)) });
  await click($('.callcard .callbtn.yes'));
  await settled(mock);
  mock.override('listOrders', (j: any) =>
    stale ? { ...j, items: j.items.map((i: any) => ({ ...i, shares_held: 0 })) } : j,
  );
  mock.advance(bar);
  await tick(50);
  await settled(mock);
  return { mock, fresh: () => (stale = false) };
}

const reviewOpens = async (mock: Mock, held: string) => {
  await waitFor(() => expect(document.querySelector('[data-do="flattenGo"]')).not.toBeNull(), { timeout: 5000 });
  expect($('#dialogBody').textContent).toContain(held);
  expect(document.querySelector('#toast')?.textContent ?? '').not.toContain('Nothing to flatten.');
  expect(mock.calls.some((c) => c.operation === 'previewFlatten')).toBe(true);
};

describe('flatten right after a fill', { timeout: 30_000 }, () => {
  for (const [bar, held] of [
    [12, '16'],
    [14, '40'],
  ] as const)
    test(`Room, bar ${bar}: the review opens with ${held} shares to sell`, async () => {
      const { mock, fresh } = await staleAfterFill(bar);
      await waitFor(() => expect($('#roomLive .runhead').textContent).toContain(held + ' sh'));
      fresh();
      await click($('[data-do="flatten"]'));
      await reviewOpens(mock, held);
    });

  test('Desk, partial fill: the queue’s Flatten position opens the review with 16 shares', async () => {
    const { mock, fresh } = await staleAfterFill(12);
    await act(async () => {
      location.hash = '#desk';
      window.dispatchEvent(new HashChangeEvent('hashchange'));
    });
    await waitFor(() => expect(document.querySelector('#main [data-do="flatten"]')).not.toBeNull(), { timeout: 5000 });
    await settled(mock).catch(() => undefined);
    fresh();
    await click($('#main [data-do="flatten"]'));
    await reviewOpens(mock, '16');
  });

  test('Ask, partial fill: "flatten" then Review flatten opens the review with 16 shares', async () => {
    const { mock, fresh } = await staleAfterFill(12);
    const { openAsk } = await import('../../shell/ask/AskDialog');
    await act(async () => openAsk());
    await act(async () => {
      $<HTMLInputElement>('#askInput').value = 'flatten my position';
      fireEvent.submit($('#askForm'));
    });
    await waitFor(() => expect(document.querySelector('#askThread [data-do="flatten"]')).not.toBeNull(), { timeout: 5000 });
    fresh();
    await click($('#askThread [data-do="flatten"]'));
    await reviewOpens(mock, '16');
  });

  test('Room: the fresh read fails while shares are held: the request-failed notice, no review, no write', async () => {
    const { mock } = await staleAfterFill(12);
    await waitFor(() => expect($('#roomLive .runhead').textContent).toContain('16 sh'));
    mock.failNext('listOrders', 503, 'UNAVAILABLE', 'The journal is restarting.');
    await click($('[data-do="flatten"]'));
    await waitFor(() => expect(document.querySelector('#toast')?.textContent).toBe('The request failed.'));
    expect(document.querySelector('[data-do="flattenGo"]')).toBeNull();
    expect(mock.calls.some((c) => c.operation === 'previewFlatten' || c.operation === 'executeFlatten')).toBe(false);
  });
});
