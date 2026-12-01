/**
 * FIX4-RATE follow-up: Positions & orders follows the run's event stream, not the next poll. The journal is
 * invalidated by the fill that completes the entry wherever the person is, so leaving the Agent Room the moment the
 * run turns Open shows the server's figures at once (polls run every 10 s while a run moves; this allows 3 s).
 */
import { expect, test, type Page } from '@playwright/test';
import { approveBtn, go, main, open } from './h';

/** "R-1042 · Open": the run picker of the Agent Room names the run's status */
const picked = (p: Page) => p.locator('select[name="activeRun"] option:checked');

const cell = (p: Page, name: string) => {
  const heads = ['Run', 'Instrument', 'Order state', 'Held', 'Protected', 'Avg price', 'Mark', 'Market P&L', 'Actions'];
  return main(p).locator('tbody tr').first().locator('td').nth(heads.indexOf(name));
};

test.describe('[trading][orders] the journal follows the stream', () => {
  test('leaving the Room the moment the fill completes: Held and Order state are right within 3 s', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    // the moment the entry completes (bar 13: 40 held), leave for Positions & orders
    await expect(picked(page)).toHaveText('R-1042 · Partial fill', { timeout: 15_000 });
    await expect(picked(page)).toHaveText('R-1042 · Open', { timeout: 5_000 });
    await go(page, 'orders');
    await expect(cell(page, 'Order state')).toContainText(/Open|Exiting/, { timeout: 3_000 });
    await expect(cell(page, 'Held')).toHaveText(/^(40|15)$/, { timeout: 3_000 });
    // never the partial figures of the earlier fill presented as current
    await expect(cell(page, 'Held')).not.toHaveText('16');
  });

  test('on Positions & orders while the run fills: the figures move with the stream', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await go(page, 'orders');
    await expect(cell(page, 'Held')).toHaveText('16', { timeout: 15_000 });
    await expect(cell(page, 'Order state')).toContainText('Partial fill');
    await expect(cell(page, 'Held')).toHaveText('40', { timeout: 4_000 });
    await expect(cell(page, 'Order state')).toContainText('Open');
  });
});
