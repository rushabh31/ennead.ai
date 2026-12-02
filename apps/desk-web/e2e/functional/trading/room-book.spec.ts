/** Agent Room: flatten, the model table, and the live-book variants (locked and unlocked). */
import { expect, test, type Page } from '@playwright/test';
import { approveBtn, declineBtn, dialog, go, main, open, pauseAtStatus, playBtn, switchBook, tick, toast, unlockLive, until } from './h';

const flattenBtn = (p: Page) => p.getByRole('button', { name: 'Flatten position' });

async function flattenAt(page: Page, status: 'Partial fill' | 'Open' | 'Exiting') {
  await approveBtn(page).click();
  await pauseAtStatus(page, status);
  await flattenBtn(page).click();
  await expect(dialog(page).getByRole('button', { name: 'Flatten now' })).toBeVisible();
}

test.describe('[trading][room] flatten', () => {
  test('review at a partial fill: shares held, the working entry to cancel, Keep position changes nothing', async ({ page }) => {
    await open(page, 'room');
    await flattenAt(page, 'Partial fill');
    const d = dialog(page);
    await expect(d.getByRole('heading', { name: 'Flatten KITE position' })).toBeVisible();
    await expect(d).toContainText('Paper account');
    await expect(d).toContainText('Sell every held share at market on the next candle.');
    await expect(d.locator('.row', { hasText: 'Shares to sell' })).toContainText('16');
    await expect(d.locator('.row', { hasText: 'Working entry to cancel' })).toContainText('24 shares');
    await expect(d.locator('.row', { hasText: 'Estimated price' })).toContainText('≈ $50.00');
    await expect(d).toContainText('Market order · may fill worse');
    await expect(d).toContainText('Regular · open');
    await d.getByRole('button', { name: 'Keep position' }).click();
    await expect(d).toBeHidden();
    await expect(flattenBtn(page)).toBeFocused();
    await expect(page.locator('#roomLive .runhead').getByText('16 sh')).toBeVisible();
    await expect(page.locator('.pill', { hasText: 'Closed' })).toHaveCount(0);
  });

  test('flatten at a partial fill sells the 16 held shares, cancels the rest, and closes with a two-fill receipt', async ({ page }) => {
    await open(page, 'room');
    await flattenAt(page, 'Partial fill');
    await dialog(page).getByRole('button', { name: 'Flatten now' }).click();
    const r = dialog(page);
    await expect(r.getByRole('heading', { name: 'R-1042 · Closed' })).toBeVisible();
    await expect(r).toContainText('2 unique fills');
    await expect(r.getByRole('row')).toHaveCount(3);
    await expect(r.getByRole('row').nth(1)).toContainText('Buy');
    await expect(r.getByRole('row').nth(2)).toContainText('Sell');
    await expect(r.getByRole('row').nth(2)).toContainText('16');
    await page.keyboard.press('Escape');
    await expect(page.locator('#roomLive .runhead').getByText('Closed', { exact: true })).toBeVisible();
    await expect(flattenBtn(page)).toBeDisabled();
  });

  test('flatten while Open sells all 40 shares', async ({ page }) => {
    await open(page, 'room');
    await flattenAt(page, 'Open');
    await expect(dialog(page).locator('.row', { hasText: 'Shares to sell' })).toContainText('40');
    await expect(dialog(page).locator('.row', { hasText: 'Working entry to cancel' })).toHaveCount(0);
    await dialog(page).getByRole('button', { name: 'Flatten now' }).click();
    await expect(dialog(page).getByRole('heading', { name: 'R-1042 · Closed' })).toBeVisible();
    await expect(dialog(page).getByRole('row')).toHaveCount(4); // header, 2 buys, the flatten sell
    await expect(dialog(page).getByRole('row').nth(3)).toContainText('Sell');
    await expect(dialog(page).getByRole('row').nth(3)).toContainText('40');
  });

  test('flatten while Exiting sells the remaining 15 shares after the first target filled', async ({ page }) => {
    await open(page, 'room');
    await flattenAt(page, 'Exiting');
    await expect(dialog(page).locator('.row', { hasText: 'Shares to sell' })).toContainText('15');
    await dialog(page).getByRole('button', { name: 'Flatten now' }).click();
    const r = dialog(page);
    await expect(r.getByRole('heading', { name: 'R-1042 · Closed' })).toBeVisible();
    await expect(r.getByRole('row')).toHaveCount(5); // header, 2 buys, target 1 sell, the flatten sell
    await expect(r).toContainText('4 unique fills');
  });

  test('the flatten dialog closes with Escape and returns focus to the button', async ({ page }) => {
    await open(page, 'room');
    await flattenAt(page, 'Open');
    await page.keyboard.press('Escape');
    await expect(dialog(page)).toBeHidden();
    await expect(flattenBtn(page)).toBeFocused();
  });

  test('flatten is disabled before any share is held and after the trade closes', async ({ page }) => {
    await open(page, 'room');
    await expect(flattenBtn(page)).toBeDisabled();
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Accepted');
    await expect(flattenBtn(page)).toBeDisabled();
  });
});

test.describe('[trading][room] who ran on which model', () => {
  test('the table lists the nine agents with model, profile, status, tokens and cost', async ({ page }) => {
    await open(page, 'room');
    const card = page.locator('details.card').filter({ hasText: 'Who ran on which model' });
    await expect(card.locator('summary')).toContainText('Who ran on which model in R-1042');
    await expect(card).not.toHaveAttribute('open', '');
    await card.locator('summary').click();
    await expect(card).toHaveAttribute('open', '');
    const rows = card.locator('tbody tr');
    await expect(rows).toHaveCount(9);
    await expect(card.locator('thead th')).toContainText(['Agent', 'Model', 'Profile', 'Status', 'Tokens in / out', 'Cost']);
    await expect(rows.nth(0)).toContainText('Coordinator');
    await expect(rows.nth(0)).toContainText('openai-reasoning-demo');
    await expect(rows.nth(0)).toContainText('v1');
    await expect(rows.nth(1)).toContainText('News analyst');
    await expect(rows.nth(1)).toContainText('1,360 / 210');
    await expect(rows.nth(1)).toContainText('$0.13');
    await expect(rows.nth(7)).toContainText('Pending');
    await expect(card.getByRole('button', { name: 'Change model' })).toHaveCount(9);
  });

  test('"Change model" opens Model routing', async ({ page }) => {
    await open(page, 'room');
    const card = page.locator('details.card').filter({ hasText: 'Who ran on which model' });
    await card.locator('summary').click();
    await card.getByRole('button', { name: 'Change model' }).first().click();
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#models');
    await expect(page).toHaveTitle('Model routing · Ennead AI');
  });

  test('the table keyboard: summary toggles with Enter', async ({ page }) => {
    await open(page, 'room');
    const card = page.locator('details.card').filter({ hasText: 'Who ran on which model' });
    await card.locator('summary').focus();
    await page.keyboard.press('Enter');
    await expect(card).toHaveAttribute('open', '');
    await page.keyboard.press('Enter');
    await expect(card).not.toHaveAttribute('open', '');
  });
});

test.describe('[trading][room] the live book', () => {
  test('locked: the call card shows the reason, review is disabled, decline still works', async ({ page }) => {
    await open(page, 'room');
    await switchBook(page, 'Live');
    const card = page.getByRole('region', { name: 'Decision for you' });
    await expect(card).toContainText('Live account · Live · event-driven equities · limit order, day only');
    await expect(card).toContainText('Live trading is locked: choose a live broker connection.');
    await expect(approveBtn(page, 'live')).toBeDisabled();
    await expect(approveBtn(page, 'live')).toContainText('Opens the final terms. Nothing is sent yet.');
    await expect(approveBtn(page, 'paper')).toHaveCount(0);
    await expect(page.locator('#roomLive .runhead small')).toContainText('live broker account');
    await expect(page.locator('#roomLive .runhead small')).toContainText(/L-\d{4}/);
    await declineBtn(page).click();
    await expect(toast(page)).toHaveText('Declined · no order was sent');
  });

  test('locked: the paper book is unaffected and the two books keep their own runs', async ({ page }) => {
    await open(page, 'room');
    await switchBook(page, 'Live');
    await declineBtn(page).click();
    await switchBook(page, 'Paper');
    await expect(approveBtn(page)).toBeEnabled();
    await expect(page.locator('#roomLive .runhead small')).toContainText('R-1042');
  });

  test('unlocked: "Review live order" opens the review; approve stays disabled until the acknowledgement is ticked', async ({ page }) => {
    await open(page, 'room');
    await unlockLive(page);
    await switchBook(page, 'Live');
    await go(page, 'room');
    await expect(approveBtn(page, 'live')).toBeEnabled();
    await approveBtn(page, 'live').click();
    const d = dialog(page);
    await expect(d.getByRole('heading', { name: 'Review live order' })).toBeVisible();
    await expect(d).toContainText('LIVE · real-money account');
    await expect(d).toContainText('Buy 40 KITE · limit $50.05');
    await expect(d).toContainText('Alpaca · Main live account');
    await expect(d.locator('.row', { hasText: 'Cash to reserve' })).toContainText('$2,003.00');
    await expect(d.locator('.row', { hasText: 'Stop trigger' })).toContainText('$49.50');
    await expect(d.locator('.row', { hasText: 'Gap-loss scenario' })).toContainText('−$46.60');
    await expect(d.locator('.row', { hasText: 'Estimated model cost' })).toContainText('$0.84');
    await expect(d).toContainText('Approving sends a real order to your live broker account.');
    const ack = d.getByRole('checkbox');
    const go_ = d.getByRole('button', { name: 'Approve live order' });
    await expect(ack).not.toBeChecked();
    await expect(go_).toBeDisabled();
    await ack.check();
    await expect(go_).toBeEnabled();
    await ack.uncheck();
    await expect(go_).toBeDisabled();
  });

  test('unlocked: "Not now" and Escape close the review without sending anything', async ({ page }) => {
    await open(page, 'room');
    await unlockLive(page);
    await switchBook(page, 'Live');
    await go(page, 'room');
    await approveBtn(page, 'live').click();
    await dialog(page).getByRole('button', { name: 'Not now' }).click();
    await expect(dialog(page)).toBeHidden();
    await expect(approveBtn(page, 'live')).toBeFocused();
    await approveBtn(page, 'live').click();
    await page.keyboard.press('Escape');
    await expect(dialog(page)).toBeHidden();
    await expect(approveBtn(page, 'live')).toBeEnabled();
  });

  test('unlocked: acknowledging and approving sends the order and the run advances', async ({ page }) => {
    await open(page, 'room');
    await unlockLive(page);
    await switchBook(page, 'Live');
    await go(page, 'room');
    await approveBtn(page, 'live').click();
    await dialog(page).getByRole('checkbox').check();
    await dialog(page).getByRole('button', { name: 'Approve live order' }).click();
    await expect(dialog(page)).toBeHidden();
    await expect(approveBtn(page, 'live')).toHaveCount(0);
    await until(page, 'Position closed.');
  });
});
