/** Themes and widths of the trading screens: operable in dark, and no horizontal overflow on a phone. */
import { expect, test, type Page } from '@playwright/test';
import { approveBtn, declineBtn, dialog, go, main, open, pauseAtStatus, until } from './h';

const noOverflow = async (page: Page) => expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(391);

test.describe('[trading][layout] dark theme', () => {
  test('room: approve and watch the run in the dark theme', async ({ page }) => {
    await open(page, 'room', { theme: 'dark' });
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
    await expect(page.getByRole('region', { name: 'Decision for you' })).toBeVisible();
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Open');
    await expect(page.locator('#tv svg, #tv .plot').first()).toBeVisible();
    await page.reload();
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
  });

  test('orders, receipts, mandates and guard render and operate in dark', async ({ page }) => {
    await open(page, 'room', { theme: 'dark' });
    await declineBtn(page).click();
    await go(page, 'receipts');
    await main(page).getByRole('button', { name: 'Open receipt' }).click();
    await expect(dialog(page).getByRole('heading', { name: 'R-1042 · Declined' })).toBeVisible();
    await page.keyboard.press('Escape');
    await go(page, 'mandates');
    await expect(main(page).locator('section.card.pad')).toHaveCount(1);
    await go(page, 'guard');
    await expect(main(page).getByRole('switch')).toHaveCount(5);
    await go(page, 'orders');
    await expect(main(page)).toContainText('No paper orders yet.');
  });
});

test.describe('[trading][layout] phone (390)', () => {
  test('room: call card, controls and transcript are reachable; the run can be approved', async ({ page }) => {
    await open(page, 'room', { width: 390, height: 844 });
    await noOverflow(page);
    await expect(page.locator('#quicknav')).toBeVisible();
    await approveBtn(page).scrollIntoViewIfNeeded();
    await expect(approveBtn(page)).toBeVisible();
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Open');
    await expect(page.locator('#scrub')).toBeVisible();
    await expect(page.locator('#tplay')).toBeVisible();
    await noOverflow(page);
  });

  test('receipts: stacked archive and a receipt dialog that fits', async ({ page }) => {
    await open(page, 'room', { width: 390, height: 844 });
    await approveBtn(page).click();
    await until(page, 'Position closed.');
    await expect(dialog(page)).toBeVisible();
    const box = (await dialog(page).boundingBox())!;
    expect(box.x + box.width).toBeLessThanOrEqual(391);
    await page.keyboard.press('Escape');
    await go(page, 'receipts');
    await expect(main(page).locator('tbody tr td[data-label]').first()).toBeVisible();
    await noOverflow(page);
  });

  test('guard, mandates and opportunities use the bottom navigation to move around', async ({ page }) => {
    await open(page, 'guard', { width: 390, height: 844 });
    await expect(page.locator('#quicknav')).toBeVisible();
    await noOverflow(page);
    await go(page, 'mandates');
    await noOverflow(page);
    await go(page, 'opportunities');
    await noOverflow(page);
    await go(page, 'orders');
    await noOverflow(page);
  });
});

test.describe('[trading][layout] tablet and wide', () => {
  for (const width of [1100, 1920]) {
    test(`desk and room at ${width}px have no horizontal overflow`, async ({ page }) => {
      await open(page, 'desk', { width, height: 1000 });
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width + 1);
      await go(page, 'room');
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width + 1);
    });
  }
});
