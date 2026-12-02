// @vitest-environment jsdom
import { describe, expect, test, vi } from 'vitest';
import { showReceipt } from '../../components/ReceiptDialog';
import { $, screenOf, act, click, dialogHtml, dialogTitle, driveTo, mainHtml, mountRoute, reference, sameMarkup, settled } from './helpers';

const closed = (s: any) => Object.assign(s.runs[0], { status: 'Closed', answer: 'approve' });
const declined = (s: any) => Object.assign(s.runs[0], { status: 'Declined', answer: 'decline', bar: 10 });

describe('receipts: archive', () => {
  test.each(['light', 'dark'] as const)('empty archive (%s)', async (theme) => {
    const ref = await reference('receipts', { theme });
    await mountRoute('receipts', { theme });
    sameMarkup(mainHtml(), screenOf(ref.main()));
  });

  test('a closed trade and a declined proposal', async () => {
    const ref = await reference('receipts', {}, closed);
    await mountRoute('receipts', {}, driveTo('Closed'));
    sameMarkup(mainHtml(), screenOf(ref.main()));
  });

  test('a declined run shows dashes for the figures', async () => {
    const ref = await reference('receipts', {}, declined);
    await mountRoute('receipts', {}, driveTo('Declined'));
    sameMarkup(mainHtml(), screenOf(ref.main()));
  });

  test('the live book has its own archive and empty copy', async () => {
    const ref = await reference('receipts', { env: 'live' });
    await mountRoute('receipts', { env: 'live' });
    sameMarkup(mainHtml(), screenOf(ref.main()));
  });
});

describe('receipts: dialog', () => {
  test('closed receipt: totals, sentence, cost rows and fills', async () => {
    const ref = await reference('receipts', {}, closed);
    const { mock } = await mountRoute('receipts', {}, driveTo('Closed'));
    await click($('[data-do=receipt][data-arg=R-1042]'));
    await settled(mock);
    await act(async () => void (await new Promise((d) => setTimeout(d, 20))));
    await ref.act('receipt', 'R-1042');
    expect(dialogTitle()).toBe(ref.dialog().title);
    sameMarkup(dialogHtml(), ref.dialog().html);
    expect(dialogHtml()).toContain('Subtract $0.84 of model spend and $0.16 of other allocated costs');
  });

  test('declined receipt', async () => {
    const ref = await reference('receipts', {}, declined);
    const { mock } = await mountRoute('receipts', {}, driveTo('Declined'));
    await click($('[data-do=receipt][data-arg=R-1042]'));
    await settled(mock);
    await act(async () => void (await new Promise((d) => setTimeout(d, 20))));
    await ref.act('receipt', 'R-1042');
    expect(dialogTitle()).toBe(ref.dialog().title);
    sameMarkup(dialogHtml(), ref.dialog().html);
  });

  test('Export JSON downloads the receipt; Inspect trace opens the room', async () => {
    const { mock } = await mountRoute('receipts', {}, driveTo('Closed'));
    await click($('[data-do=receipt][data-arg=R-1042]'));
    await act(async () => void (await new Promise((d) => setTimeout(d, 30))));
    const create = vi.fn(() => 'blob:x');
    Object.assign(URL, { createObjectURL: create, revokeObjectURL: vi.fn() });
    const clicked = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
    await click($('#dialogBody [data-do=exportReceipt]'));
    await act(async () => void (await new Promise((d) => setTimeout(d, 30))));
    expect(mock.calls.some((c) => c.operation === 'exportRunReceipt')).toBe(true);
    expect(create).toHaveBeenCalled();
    expect(clicked).toHaveBeenCalled();
    await click($('#dialogBody [data-do=openRun]'));
    expect(location.hash).toBe('#room');
  });
});

describe('receipts: which read', () => {
  test('a closed row reads the trade receipt', async () => {
    const { mock } = await mountRoute('receipts', {}, driveTo('Closed'));
    await click($('[data-do=receipt][data-arg=R-1042]'));
    await settled(mock);
    expect(mock.calls.filter((c) => c.operation === 'getTradeReceipt')).toHaveLength(1);
    expect(mock.calls.filter((c) => c.operation === 'getRunReceipt')).toHaveLength(0);
  });

  test('a declined row reads the run receipt', async () => {
    const { mock } = await mountRoute('receipts', {}, driveTo('Declined'));
    await click($('[data-do=receipt][data-arg=R-1042]'));
    await settled(mock);
    expect(mock.calls.filter((c) => c.operation === 'getTradeReceipt')).toHaveLength(0);
    expect(mock.calls.filter((c) => c.operation === 'getRunReceipt')).toHaveLength(1);
  });

  test('the receipt reads name the book: paper reads say paper, the live book says live', async () => {
    const { mock } = await mountRoute('receipts', {}, driveTo('Closed'));
    await click($('[data-do=receipt][data-arg=R-1042]'));
    await settled(mock);
    expect(mock.calls.find((c) => c.operation === 'getTradeReceipt')?.url).toContain('environment=paper');
    await act(async () => showReceipt(mock.seedRunId));
    await settled(mock);
    expect(mock.calls.find((c) => c.operation === 'getRunReceipt')?.url).toContain('environment=paper');
  });

  test('in the live book every receipt read carries environment=live', async () => {
    const { mock } = await mountRoute('receipts', { env: 'live' });
    await act(async () => showReceipt('00000000-0000-4000-8000-0000000000aa'));
    await act(async () => void (await new Promise((d) => setTimeout(d, 30))));
    const read = mock.calls.find((c) => c.operation === 'getRunReceipt');
    expect(read?.url).toContain('environment=live');
    expect(mock.calls.some((c) => c.operation === 'getRunReceipt' && c.url.includes('environment=paper'))).toBe(false);
  });

  test('showReceipt(runId) from any screen titles the dialog from the receipt itself', async () => {
    const { mock } = await mountRoute('orders', {}, driveTo('Closed'));
    await act(async () => showReceipt(mock.seedRunId));
    await settled(mock);
    await act(async () => void (await new Promise((d) => setTimeout(d, 30))));
    expect(dialogTitle()).toBe('R-1042 · Closed');
  });

  test('a failed read shows the server message in the dialog', async () => {
    const { mock } = await mountRoute('receipts', {}, driveTo('Closed'));
    mock.failNext('getTradeReceipt', 503, 'UNAVAILABLE', 'The ledger is restarting.');
    await click($('[data-do=receipt][data-arg=R-1042]'));
    await act(async () => void (await new Promise((d) => setTimeout(d, 30))));
    expect($('#dialogBody .notice').textContent).toBe('The ledger is restarting.');
  });
});
