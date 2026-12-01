/** Positions & orders (the journal) and Trade receipts (the archive and the receipt dialog). */
import { expect, test, type Page } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { approveBtn, declineBtn, dialog, go, main, open, pauseAtStatus, playBtn, switchBook, tick, until } from './h';

const jrow = (p: Page) => main(p).locator('tbody tr');
const cell = (p: Page, name: string) => {
  const heads = ['Run', 'Instrument', 'Order state', 'Held', 'Protected', 'Avg price', 'Mark', 'Market P&L', 'Actions'];
  return jrow(p).first().locator('td').nth(heads.indexOf(name));
};

test.describe('[trading][orders] order journal', () => {
  test('empty before a run is accepted, with the empty-state copy', async ({ page }) => {
    await open(page, 'orders');
    await expect(main(page).getByRole('heading', { level: 1 })).toHaveText('Positions & orders');
    await expect(main(page)).toContainText('Confirmed paper exposure, protection and the execution trace for each order.');
    await expect(jrow(page)).toHaveCount(0);
    await expect(main(page)).toContainText('No paper orders yet. Open the Agent Room to review the proposed entry.');
  });

  test('accepted: the working entry is a journal row with nothing held and no Flatten', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Accepted');
    await go(page, 'orders');
    await expect(jrow(page)).toHaveCount(1);
    await expect(cell(page, 'Run')).toHaveText('R-1042');
    await expect(cell(page, 'Instrument')).toHaveText('KITE');
    await expect(cell(page, 'Order state')).toContainText('Accepted');
    await expect(cell(page, 'Held')).toHaveText('0');
    await expect(cell(page, 'Avg price')).toHaveText('—');
    await expect(cell(page, 'Actions').getByRole('button', { name: 'Inspect on chart' })).toBeVisible();
    await expect(cell(page, 'Actions').getByRole('button', { name: 'Flatten' })).toHaveCount(0);
    await expect(main(page).locator('.notice')).toHaveCount(0);
  });

  test('partial fill: warning notice, 16 held, 0 protected (flagged), average price and Flatten', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Partial fill');
    await go(page, 'orders');
    await expect(main(page).locator('.notice.warn')).toContainText('Partial fill · 16 shares held, 0 confirmed protected. The protective stop is awaiting broker confirmation.');
    await expect(cell(page, 'Order state')).toContainText('Partial fill');
    await expect(cell(page, 'Held')).toHaveText('16');
    await expect(cell(page, 'Protected')).toHaveText('0');
    await expect(cell(page, 'Protected').locator('.mono')).toHaveClass(/neg/);
    await expect(cell(page, 'Avg price')).toHaveText('$50.00');
    await expect(cell(page, 'Mark')).toHaveText('$50.00');
    await expect(cell(page, 'Market P&L')).toHaveText('−$0.10');
    await expect(cell(page, 'Market P&L').locator('.mono')).toHaveClass(/neg/);
    await expect(cell(page, 'Actions').getByRole('button', { name: 'Flatten' })).toBeVisible();
  });

  test('open: 40 held and protected, the notice is gone, P&L positive', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Open');
    await go(page, 'orders');
    await expect(main(page).locator('.notice')).toHaveCount(0);
    await expect(cell(page, 'Order state')).toContainText('Open');
    await expect(cell(page, 'Held')).toHaveText('40');
    await expect(cell(page, 'Protected')).toHaveText('40');
    await expect(cell(page, 'Protected').locator('.mono')).not.toHaveClass(/neg/);
    await expect(cell(page, 'Avg price')).toHaveText('$50.03');
    await expect(cell(page, 'Mark')).toHaveText('$50.05');
    await expect(cell(page, 'Market P&L')).toHaveText('+$0.60');
    await expect(cell(page, 'Market P&L').locator('.mono')).toHaveClass(/pos/);
  });

  test('exiting: 15 held after the first target', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Exiting');
    await go(page, 'orders');
    await expect(cell(page, 'Order state')).toContainText('Exiting');
    await expect(cell(page, 'Held')).toHaveText('15');
    await expect(cell(page, 'Protected')).toHaveText('15');
    await expect(cell(page, 'Market P&L')).toHaveText('+$30.50');
  });

  test('closed: nothing held, final P&L, no Flatten; the journal row stays', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await until(page, 'Position closed.');
    await go(page, 'orders');
    await expect(cell(page, 'Order state')).toContainText('Closed');
    await expect(cell(page, 'Held')).toHaveText('0');
    await expect(cell(page, 'Avg price')).toHaveText('$50.03');
    await expect(cell(page, 'Market P&L')).toHaveText('+$27.40');
    await expect(cell(page, 'Actions').getByRole('button', { name: 'Flatten' })).toHaveCount(0);
    await page.reload();
    await expect(cell(page, 'Order state')).toContainText('Closed');
  });

  test('a declined proposal never reaches the journal', async ({ page }) => {
    await open(page, 'room');
    await declineBtn(page).click();
    await go(page, 'orders');
    await expect(jrow(page)).toHaveCount(0);
  });

  test('"Inspect on chart" opens the Agent Room on that run', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Open');
    await go(page, 'orders');
    await cell(page, 'Actions').getByRole('button', { name: 'Inspect on chart' }).click();
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#room');
    await expect(page.locator('#roomLive .runhead')).toContainText('R-1042');
    await expect(page.locator('#roomLive .runhead')).toContainText('40 sh');
  });

  test('"Flatten" from the journal opens the review and closing the trade empties the held column', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Open');
    await go(page, 'orders');
    await cell(page, 'Actions').getByRole('button', { name: 'Flatten' }).click();
    await expect(dialog(page).getByRole('heading', { name: 'Flatten KITE position' })).toBeVisible();
    await dialog(page).getByRole('button', { name: 'Keep position' }).click();
    await expect(cell(page, 'Held')).toHaveText('40');
    await cell(page, 'Actions').getByRole('button', { name: 'Flatten' }).click();
    await dialog(page).getByRole('button', { name: 'Flatten now' }).click();
    await expect(dialog(page).getByRole('heading', { name: 'R-1042 · Closed' })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(cell(page, 'Order state')).toContainText('Closed');
    await expect(cell(page, 'Held')).toHaveText('0');
  });

  test('the live book has its own journal (empty while locked)', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Open');
    await go(page, 'orders');
    await switchBook(page, 'Live');
    await expect(jrow(page)).toHaveCount(0);
    await expect(main(page)).toContainText('No live orders yet. Open the Agent Room to review the proposed entry.');
    await switchBook(page, 'Paper');
    await expect(jrow(page)).toHaveCount(1);
  });

  test('phone width (390): the journal stacks into labelled cells', async ({ page }) => {
    await open(page, 'room', { width: 390, height: 844 });
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Open');
    await go(page, 'orders');
    await expect(page.locator('#quicknav')).toBeVisible();
    await expect(jrow(page).first().locator('td[data-label="Held"]')).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(391);
  });
});

test.describe('[trading][receipts] archive and receipt dialog', () => {
  test('empty archive copy', async ({ page }) => {
    await open(page, 'receipts');
    await expect(main(page).getByRole('heading', { level: 1 })).toHaveText('Trade receipts');
    await expect(main(page)).toContainText('Reconciled fills, retained decisions and attributed costs.');
    await expect(main(page)).toContainText('A receipt appears when a paper position closes or a proposal is declined.');
    await expect(jrow(page)).toHaveCount(0);
  });

  test('an open trade has no receipt yet; closing adds a Closed row with the cash change and the net contribution', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Open');
    await go(page, 'receipts');
    await expect(jrow(page)).toHaveCount(0);
    await go(page, 'room');
    await playBtn(page).click();
    await until(page, 'Position closed.');
    await page.keyboard.press('Escape');
    await go(page, 'receipts');
    await expect(jrow(page)).toHaveCount(1);
    await expect(jrow(page).first()).toContainText('R-1042');
    await expect(jrow(page).first()).toContainText('Closed');
    await expect(jrow(page).first()).toContainText('+$27.40');
    await expect(jrow(page).first()).toContainText('+$26.40');
  });

  test('closed receipt: totals, cost breakdown and the fills table', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await until(page, 'Position closed.');
    await page.keyboard.press('Escape');
    await go(page, 'receipts');
    await jrow(page).first().getByRole('button', { name: 'Open receipt' }).click();
    const d = dialog(page);
    await expect(d.getByRole('heading', { name: 'R-1042 · Closed' })).toBeVisible();
    await expect(d).toContainText('Paper receipt');
    await expect(d).toContainText('4 unique fills');
    await expect(d).toContainText('0 shares held');
    await expect(d.locator('.receipt-tot')).toContainText('Broker cash change');
    await expect(d.locator('.receipt-tot')).toContainText('+$27.40');
    await expect(d.locator('.receipt-tot')).toContainText('Net trade contribution');
    await expect(d.locator('.receipt-tot')).toContainText('+$26.40');
    await expect(d).toContainText('Gross gain +$27.80 − broker fees $0.40 = broker cash +$27.40. Subtract $0.84 of model spend and $0.16 of other allocated costs to reach +$26.40.');
    const costs: [string, string][] = [
      ['Entry basis', '$2,001.20'], ['Exit proceeds', '$2,029.00'], ['Gross realized gain', '+$27.80'], ['Broker fees', '−$0.40'],
      ['Broker cash change', '+$27.40'], ['Model costs · direct + shared', '−$0.84'], ['Other allocated costs', '−$0.16'],
    ];
    for (const [k, v] of costs) await expect(d.locator('.row', { hasText: k }).first()).toContainText(v);
    const fills = d.getByRole('row');
    await expect(fills).toHaveCount(5);
    await expect(fills.nth(1)).toContainText('Buy');
    await expect(fills.nth(1)).toContainText('16');
    await expect(fills.nth(2)).toContainText('24');
    await expect(fills.nth(3)).toContainText('Sell');
    await expect(fills.nth(3)).toContainText('25');
    await expect(fills.nth(4)).toContainText('15');
    await expect(fills.nth(1)).toContainText('10:12 ET');
    await page.keyboard.press('Escape');
    await expect(dialog(page)).toBeHidden();
    await expect(jrow(page).first().getByRole('button', { name: 'Open receipt' })).toBeFocused();
  });

  test('declined receipt: reason, zero shares, research cost kept, export and trace', async ({ page }) => {
    await open(page, 'room');
    await declineBtn(page).click();
    await go(page, 'receipts');
    await expect(jrow(page).first()).toContainText('Declined');
    await expect(jrow(page).first().locator('td').nth(2)).toHaveText('—');
    await expect(jrow(page).first().locator('td').nth(3)).toHaveText('—');
    await jrow(page).first().getByRole('button', { name: 'Open receipt' }).click();
    const d = dialog(page);
    await expect(d.getByRole('heading', { name: 'R-1042 · Declined' })).toBeVisible();
    await expect(d).toContainText('You declined the proposal. No order was submitted and no cash was reserved.');
    await expect(d.locator('.row', { hasText: 'Shares ordered' })).toContainText('0');
    await expect(d.locator('.row', { hasText: 'Research cost kept with the run' })).toContainText(/\$0\.\d\d/);
    await expect(d.getByRole('button', { name: 'Export JSON' })).toBeVisible();
    await expect(d.getByRole('button', { name: 'Inspect trace' })).toBeVisible();
  });

  test('Export JSON downloads the receipt of a closed trade with its fills and costs', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await until(page, 'Position closed.');
    // the receipt opens by itself when the run closes
    await expect(dialog(page).getByRole('heading', { name: 'R-1042 · Closed' })).toBeVisible();
    const [download] = await Promise.all([page.waitForEvent('download'), dialog(page).getByRole('button', { name: 'Export JSON' }).click()]);
    expect(download.suggestedFilename()).toBe('R-1042-receipt.json');
    const path = await download.path();
    const body = JSON.parse(readFileSync(path!, 'utf8'));
    expect(JSON.stringify(body)).toContain('R-1042');
    expect(body.status ?? body.run?.status).toBe('Closed');
    expect(JSON.stringify(body)).toContain('50.75');
    expect(JSON.stringify(body)).toContain('27.40');
    expect(JSON.stringify(body)).toMatch(/26\.40/);
    expect(JSON.stringify(body)).toMatch(/0\.84/);
    // money is text, never a JSON number
    expect(JSON.stringify(body)).not.toMatch(/"(broker_cash_change|net_contribution|gross_realized|broker_fees)":\s*-?\d/);
  });

  test('Export JSON on a declined receipt names the reason', async ({ page }) => {
    await open(page, 'room');
    await declineBtn(page).click();
    await go(page, 'receipts');
    await jrow(page).first().getByRole('button', { name: 'Open receipt' }).click();
    const [download] = await Promise.all([page.waitForEvent('download'), dialog(page).getByRole('button', { name: 'Export JSON' }).click()]);
    const body = JSON.parse(readFileSync((await download.path())!, 'utf8'));
    expect(JSON.stringify(body)).toContain('R-1042');
    expect(JSON.stringify(body)).toContain('Declined');
  });

  test('Inspect trace closes the dialog and opens the room on that run', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await until(page, 'Position closed.');
    await page.keyboard.press('Escape');
    await go(page, 'receipts');
    await jrow(page).first().getByRole('button', { name: 'Open receipt' }).click();
    await dialog(page).getByRole('button', { name: 'Inspect trace' }).click();
    await expect(dialog(page)).toBeHidden();
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#room');
    await expect(page.locator('#roomLive .runhead')).toContainText('R-1042');
    await expect(playBtn(page)).toContainText('Replay the trade');
  });

  test('a flattened trade keeps its receipt after reload', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Open');
    await page.getByRole('button', { name: 'Flatten position' }).click();
    await dialog(page).getByRole('button', { name: 'Flatten now' }).click();
    await expect(dialog(page).getByRole('heading', { name: 'R-1042 · Closed' })).toBeVisible();
    await page.keyboard.press('Escape');
    await go(page, 'receipts');
    await page.reload();
    await expect(jrow(page)).toHaveCount(1);
    await expect(jrow(page).first()).toContainText('Closed');
  });

  test('two runs give two archive rows; each opens its own receipt', async ({ page }) => {
    await open(page, 'room');
    await declineBtn(page).click();
    await page.getByRole('button', { name: 'New research run' }).first().click();
    await dialog(page).getByRole('button', { name: 'Start the crew' }).click();
    await until(page, 'Waiting for you', page.locator('#roomLive .runhead'));
    await approveBtn(page).click();
    await until(page, 'Position closed.');
    await page.keyboard.press('Escape');
    await go(page, 'receipts');
    await expect(jrow(page)).toHaveCount(2);
    await expect(jrow(page).nth(0)).toContainText('R-1043');
    await expect(jrow(page).nth(1)).toContainText('R-1042');
    await jrow(page).nth(1).getByRole('button', { name: 'Open receipt' }).click();
    await expect(dialog(page).getByRole('heading', { name: 'R-1042 · Declined' })).toBeVisible();
  });

  test('the live book archive is separate and empty', async ({ page }) => {
    await open(page, 'room');
    await declineBtn(page).click();
    await go(page, 'receipts');
    await switchBook(page, 'Live');
    await expect(jrow(page)).toHaveCount(0);
    await expect(main(page)).toContainText('A receipt appears when a live position closes or a proposal is declined.');
  });
});
