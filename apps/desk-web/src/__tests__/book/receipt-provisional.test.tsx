// @vitest-environment jsdom
// deviation: receipt-provisional
/**
 * Rulings §20: a provisional receipt carries a "Provisional" pill wherever its money is shown (the dialog, the receipt
 * archive, the order journal) and the dialog says when the final figures arrive. An open dialog follows the receipt
 * from provisional to final when the store invalidates it (this file) or the run's stream reports a new revision
 * (receipt-live-stream.test.tsx). Money stays the server's string.
 */
import { render } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import { resetClient } from '../../api/client';
import { createMock, installMock, type Mock } from '../../mocks';
import Receipts from '../../screens/receipts';
import { DialogHost } from '../../shell/dialog';
import { StoreProvider, useStore, type Store } from '../../state/store';
import { resetBook } from '../../theme/book';
import { setTheme } from '../../theme/theme';
import { $, act, click, dialogHtml, driveTo, mainHtml, mountRoute, settled } from './helpers';

const PILL = '<span class="pill warn">Provisional</span>';
const LINE = 'Final figures arrive when pending fees and model charges are booked.';

/** the fixture's first revision (net 26.45) before the pending fee and model invoice are booked */
const provisional = (body: any) => ({ ...body, revision: 1, status: 'provisional', net_contribution: '26.45' });
const finalRev = (body: any) => ({ ...body, revision: 2, status: 'final', net_contribution: '26.40' });
const rowsProvisional = (body: any) => ({ ...body, items: body.items.map((r: any) => ({ ...r, receipt_status: 'provisional' })) });
const rowsFinal = (body: any) => ({ ...body, items: body.items.map((r: any) => ({ ...r, receipt_status: 'final' })) });

const wait = (ms = 30) => act(async () => void (await new Promise((d) => setTimeout(d, ms))));

describe('receipts: provisional', () => {
  test('the archive shows the Provisional pill beside the disposition of a provisional receipt', async () => {
    await mountRoute('receipts', {}, (mock) => {
      mock.override('listReceipts', rowsProvisional);
      return driveTo('Closed')(mock);
    });
    expect(mainHtml()).toContain('>Closed</span>' + PILL);
  });

  test('a final receipt has no Provisional pill in the archive', async () => {
    await mountRoute('receipts', {}, driveTo('Closed'));
    expect(mainHtml()).not.toContain('Provisional');
  });

  test('the order journal shows the Provisional pill beside the state of a closed run with a provisional receipt', async () => {
    await mountRoute('orders', {}, (mock) => {
      mock.override('listReceipts', rowsProvisional);
      return driveTo('Closed')(mock);
    });
    expect(mainHtml()).toContain('>Closed</span>' + PILL);
  });

  test('the order journal reads the receipt archive once when it lists a closed run, and not at all otherwise', async () => {
    const closed = await mountRoute('orders', {}, driveTo('Closed'));
    await wait(100);
    expect(closed.mock.calls.filter((c) => c.operation === 'listReceipts')).toHaveLength(1);
    closed.view.unmount();
    const open = await mountRoute('orders', {}, driveTo('Open'));
    await wait(100);
    expect(open.mock.calls.filter((c) => c.operation === 'listReceipts')).toHaveLength(0);
  });

  test('a final receipt has no Provisional pill in the order journal', async () => {
    await mountRoute('orders', {}, driveTo('Closed'));
    expect(mainHtml()).not.toContain('Provisional');
  });

  test('the dialog shows the pill, the muted line and the provisional figures', async () => {
    const { mock } = await mountRoute('receipts', {}, (mock) => {
      mock.override('getTradeReceipt', provisional);
      return driveTo('Closed')(mock);
    });
    await click($('[data-do=receipt][data-arg=R-1042]'));
    await settled(mock);
    await wait();
    const html = dialogHtml();
    expect(html).toContain(PILL);
    expect(html).toContain('<p class="muted" style="font-size: 13px; margin: 0px 0px 6px;">' + LINE + '</p>');
    expect(html).toContain('+$26.45');
  });

  test('a final receipt has neither the pill nor the line in the dialog', async () => {
    const { mock } = await mountRoute('receipts', {}, driveTo('Closed'));
    await click($('[data-do=receipt][data-arg=R-1042]'));
    await settled(mock);
    await wait();
    expect(dialogHtml()).not.toContain('Provisional');
    expect(dialogHtml()).not.toContain(LINE);
  });

  test('a provisional declined receipt also carries the pill and the line', async () => {
    const { mock } = await mountRoute('receipts', {}, (mock) => {
      mock.override('getRunReceipt', (b: any) => ({ ...b, status: 'provisional' }));
      return driveTo('Declined')(mock);
    });
    await click($('[data-do=receipt][data-arg=R-1042]'));
    await settled(mock);
    await wait();
    expect(dialogHtml()).toContain(PILL);
    expect(dialogHtml()).toContain(LINE);
  });
});

/** The archive and the dialog in one store, with the store in hand (to invalidate as the run's stream would). */
async function mountWithStore(prepare: (mock: Mock) => void | Promise<void>) {
  resetBook();
  setTheme('light');
  const mock = createMock({ engine: 'ennead' });
  await prepare(mock);
  resetClient();
  const uninstall = installMock(mock);
  history.replaceState(null, '', '/#receipts');
  const held: { store?: Store } = {};
  function Grab() {
    held.store = useStore();
    return null;
  }
  const view = render(
    <StoreProvider>
      <main id="main">
        <Receipts />
      </main>
      <dialog id="dialog">
        <h2 id="dialogTitle" />
        <div id="dialogBody" />
      </dialog>
      <div id="toast" hidden />
      <div id="announce" />
      <DialogHost />
      <Grab />
    </StoreProvider>,
  );
  await settled(mock);
  return { mock, view, held, uninstall };
}

describe('receipts: an open dialog follows the receipt', () => {
  test('provisional 26.45, then final 26.40 once the store invalidates the receipt', async () => {
    const { mock, view, held, uninstall } = await mountWithStore((mock) => {
      mock.override('getTradeReceipt', provisional);
      mock.override('listReceipts', rowsProvisional);
      return driveTo('Closed')(mock);
    });
    try {
      await click($('[data-do=receipt][data-arg=R-1042]'));
      await settled(mock);
      await wait();
      expect(dialogHtml()).toContain(PILL);
      expect(dialogHtml()).toContain('+$26.45');
      const reads = mock.calls.filter((c) => c.operation === 'getTradeReceipt').length;

      // the pending fee and the model invoice are booked: the server now answers with the final revision
      mock.override('getTradeReceipt', finalRev);
      mock.override('listReceipts', rowsFinal);
      await act(async () => void (await held.store!.invalidate!(['receipts'])));
      await settled(mock);
      await wait();

      expect(dialogHtml()).toContain('+$26.40');
      expect(dialogHtml()).not.toContain('+$26.45');
      expect(dialogHtml()).not.toContain('Provisional');
      expect(dialogHtml()).not.toContain('Final figures arrive');
      expect(mainHtml()).not.toContain('Provisional');
      // no polling: one more read of the receipt, not a loop
      await wait(100);
      expect(mock.calls.filter((c) => c.operation === 'getTradeReceipt').length).toBe(reads + 1);
    } finally {
      view.unmount();
      uninstall();
    }
  });
});
