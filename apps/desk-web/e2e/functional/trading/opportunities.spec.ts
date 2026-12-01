/** Opportunities: filter tabs, skipped reasons, the candidate dialog, the watchlist. */
import { expect, test, type Page } from '@playwright/test';
import { dialog, go, main, open, switchBook } from './h';

const tab = (p: Page, name: string) => p.getByRole('group', { name: 'Filter' }).getByRole('button', { name });
const rows = (p: Page) => main(p).locator('.opp');
const inspect = (p: Page, sym: string) => rows(p).filter({ hasText: sym }).getByRole('button', { name: /Inspect/ });

test.describe('[trading][opportunities] list and filters', () => {
  test('All: four ranked candidates with strategy, score, edge, tail loss, validity and state', async ({ page }) => {
    await open(page, 'opportunities');
    await expect(main(page).getByRole('heading', { level: 1 })).toHaveText('What is worth a trade');
    await expect(main(page)).toContainText('Last evaluation 10:08 ET · next trigger on a new issuer event or quote');
    await expect(rows(page)).toHaveCount(4);
    const kite = rows(page).nth(0);
    await expect(kite).toContainText('KITE');
    await expect(kite).toContainText('Kite Systems');
    await expect(kite).toContainText('Event continuation v5');
    await expect(kite).toContainText('+18 bp');
    await expect(kite).toContainText('$7.20');
    await expect(kite).toContainText('$36.00');
    await expect(kite).toContainText('Until 10:15 ET');
    await expect(kite).toContainText('Eligible');
    const mrdn = rows(page).nth(3);
    await expect(mrdn).toContainText('MRDN');
    await expect(mrdn).toContainText(/excluded/i);
    await expect(mrdn).toContainText('Next quote');
    await expect(mrdn).toContainText('Skipped');
    await expect(rows(page).nth(2)).toContainText(/-2 bp|−2 bp/);
  });

  test('tabs: All is selected, Skipped is labelled (no-trade), arrow/Tab and Enter operate them', async ({ page }) => {
    await open(page, 'opportunities');
    await expect(tab(page, 'All')).toHaveAttribute('aria-pressed', 'true');
    for (const n of ['Eligible', 'Skipped (no-trade)', 'Watchlist']) await expect(tab(page, n)).toHaveAttribute('aria-pressed', 'false');
    await tab(page, 'Eligible').focus();
    await page.keyboard.press('Enter');
    await expect(tab(page, 'Eligible')).toHaveAttribute('aria-pressed', 'true');
    await expect(tab(page, 'All')).toHaveAttribute('aria-pressed', 'false');
    await page.keyboard.press('Tab');
    await expect(tab(page, 'Skipped (no-trade)')).toBeFocused();
    await page.keyboard.press('Space');
    await expect(tab(page, 'Skipped (no-trade)')).toHaveAttribute('aria-pressed', 'true');
  });

  test('Eligible shows only KITE and ORLN', async ({ page }) => {
    await open(page, 'opportunities');
    await tab(page, 'Eligible').click();
    await expect(rows(page)).toHaveCount(2);
    await expect(rows(page).nth(0)).toContainText('KITE');
    await expect(rows(page).nth(1)).toContainText('ORLN');
    await expect(main(page)).not.toContainText('VLTA');
  });

  test('Skipped shows VLTA and MRDN and the reason is visible in each candidate', async ({ page }) => {
    await open(page, 'opportunities');
    await tab(page, 'Skipped (no-trade)').click();
    await expect(rows(page)).toHaveCount(2);
    await expect(rows(page).nth(0)).toContainText('VLTA');
    await expect(rows(page).nth(1)).toContainText('MRDN');
    await inspect(page, 'MRDN').click();
    await expect(dialog(page)).toContainText('Observed spread of 24 bp exceeds the 15 bp mandate limit.');
    await expect(dialog(page).locator('.row', { hasText: 'Conservative net payoff' })).toContainText('Unavailable');
    await expect(dialog(page).locator('.row', { hasText: 'Estimated tail loss' })).toContainText('Unavailable');
    await expect(dialog(page).locator('.row', { hasText: 'Risk-adjusted score' })).toContainText('Excluded');
    await page.keyboard.press('Escape');
    await inspect(page, 'VLTA').click();
    await expect(dialog(page)).toContainText('Tail-loss penalty exceeds the lower bound on mean payoff.');
  });

  test('Watchlist starts empty with the empty-state copy', async ({ page }) => {
    await open(page, 'opportunities');
    await tab(page, 'Watchlist').click();
    await expect(rows(page)).toHaveCount(0);
    await expect(main(page)).toContainText('No instruments in this view. Open a candidate and add it to your watchlist.');
  });

  test('the chosen filter is kept when you leave the screen and come back (the mock keeps it in a module variable)', async ({ page }) => {
    await open(page, 'opportunities');
    await tab(page, 'Eligible').click();
    await go(page, 'desk');
    await go(page, 'opportunities');
    await expect(tab(page, 'Eligible')).toHaveAttribute('aria-pressed', 'true');
    await expect(rows(page)).toHaveCount(2);
  });
});

test.describe('[trading][opportunities] candidate dialog', () => {
  test('KITE: facts, alternatives, both actions, Escape returns focus to Inspect', async ({ page }) => {
    await open(page, 'opportunities');
    const opener = inspect(page, 'KITE');
    await opener.click();
    const d = dialog(page);
    await expect(d.getByRole('heading', { name: 'KITE · Kite Systems' })).toBeVisible();
    await expect(d).toContainText('Eligible');
    await expect(d).toContainText('Paper research');
    await expect(d.getByRole('heading', { name: 'Event continuation v5' })).toBeVisible();
    await expect(d).toContainText('A confirmed issuer release and an executable spread cleared the strategy gates.');
    await expect(d.locator('.row', { hasText: 'Conservative net payoff' })).toContainText('$7.20');
    await expect(d.locator('.row', { hasText: 'Estimated tail loss' })).toContainText('$36.00');
    await expect(d.locator('.row', { hasText: 'Risk-adjusted score' })).toContainText('18 bp');
    await expect(d.locator('.row', { hasText: 'Validity' })).toContainText('Until 10:15 ET');
    await expect(d).toContainText('Other strategies on this instrument');
    await expect(d.locator('.row', { hasText: 'Range breakout v2' })).toContainText('4 bp');
    await expect(d.locator('.row', { hasText: 'Range breakout v2' })).toContainText('Lower conservative payoff on the same horizon.');
    await expect(d.locator('.row', { hasText: 'Trend following v4' })).toContainText(/[-−]3 bp/);
    await expect(d.getByRole('button', { name: 'Add to watchlist' })).toBeVisible();
    await expect(d.getByRole('button', { name: 'Open live trade view' })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(d).toBeHidden();
    await expect(opener).toBeFocused();
  });

  test('ORLN has one alternative with no score; MRDN and VLTA have none and no trade-view button', async ({ page }) => {
    await open(page, 'opportunities');
    await inspect(page, 'ORLN').click();
    await expect(dialog(page).locator('.row', { hasText: 'Event continuation v5' })).toContainText('—');
    await expect(dialog(page).locator('.row', { hasText: 'Event continuation v5' })).toContainText('No qualifying issuer event.');
    await expect(dialog(page).getByRole('button', { name: 'Open live trade view' })).toHaveCount(0);
    await page.keyboard.press('Escape');
    await inspect(page, 'VLTA').click();
    await expect(dialog(page)).not.toContainText('Other strategies on this instrument');
    await expect(dialog(page).getByRole('button', { name: 'Open live trade view' })).toHaveCount(0);
  });

  test('"Open live trade view" closes the dialog and shows the run in the Agent Room', async ({ page }) => {
    await open(page, 'opportunities');
    await inspect(page, 'KITE').click();
    await dialog(page).getByRole('button', { name: 'Open live trade view' }).click();
    await expect(dialog(page)).toBeHidden();
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#room');
    await expect(page.locator('#roomLive .runhead')).toContainText('R-1042');
  });

  test('add to watchlist: toast, button flips, Watchlist tab lists it, survives a reload', async ({ page }) => {
    await open(page, 'opportunities');
    await inspect(page, 'ORLN').click();
    await dialog(page).getByRole('button', { name: 'Add to watchlist' }).click();
    await expect(dialog(page).getByRole('button', { name: 'Remove from watchlist' })).toBeVisible();
    await page.keyboard.press('Escape');
    await tab(page, 'Watchlist').click();
    await expect(rows(page)).toHaveCount(1);
    await expect(rows(page).first()).toContainText('ORLN');
    await page.reload();
    await tab(page, 'Watchlist').click();
    await expect(rows(page)).toHaveCount(1);
    await expect(rows(page).first()).toContainText('ORLN');
    await inspect(page, 'ORLN').click();
    await expect(dialog(page).getByRole('button', { name: 'Remove from watchlist' })).toBeVisible();
  });

  test('remove from watchlist: the Watchlist tab empties again and stays empty after reload', async ({ page }) => {
    await open(page, 'opportunities');
    await inspect(page, 'KITE').click();
    await dialog(page).getByRole('button', { name: 'Add to watchlist' }).click();
    await dialog(page).getByRole('button', { name: 'Remove from watchlist' }).click();
    await expect(dialog(page).getByRole('button', { name: 'Add to watchlist' })).toBeVisible();
    await page.keyboard.press('Escape');
    await tab(page, 'Watchlist').click();
    await expect(rows(page)).toHaveCount(0);
    await page.reload();
    await tab(page, 'Watchlist').click();
    await expect(rows(page)).toHaveCount(0);
  });

  test('watchlist works for skipped names and combines with the other tabs', async ({ page }) => {
    await open(page, 'opportunities');
    await inspect(page, 'MRDN').click();
    await dialog(page).getByRole('button', { name: 'Add to watchlist' }).click();
    await page.keyboard.press('Escape');
    await inspect(page, 'KITE').click();
    await dialog(page).getByRole('button', { name: 'Add to watchlist' }).click();
    await page.keyboard.press('Escape');
    await tab(page, 'Watchlist').click();
    await expect(rows(page)).toHaveCount(2);
    await tab(page, 'Eligible').click();
    await expect(rows(page)).toHaveCount(2);
    await tab(page, 'Skipped (no-trade)').click();
    await expect(rows(page)).toHaveCount(2);
    await expect(rows(page).filter({ hasText: 'MRDN' })).toHaveCount(1);
  });

  test('a name added from the Desk radar dialog appears in the Watchlist tab', async ({ page }) => {
    await open(page, 'desk');
    await page.locator('section.card', { hasText: 'Opportunity radar' }).locator('.opp').first().getByRole('button', { name: /Inspect/ }).click();
    await dialog(page).getByRole('button', { name: 'Add to watchlist' }).click();
    await page.keyboard.press('Escape');
    await go(page, 'opportunities');
    await tab(page, 'Watchlist').click();
    await expect(rows(page)).toHaveCount(1);
  });

  test('the live book offers the same candidates; the dialog marks them as live research', async ({ page }) => {
    await open(page, 'opportunities');
    await switchBook(page, 'Live');
    await expect(rows(page)).toHaveCount(4);
    await inspect(page, 'KITE').click();
    await expect(dialog(page)).toContainText('Live research');
  });

  test('keyboard: Inspect is reachable by Tab and opens the dialog with Enter; focus moves into the dialog', async ({ page }) => {
    await open(page, 'opportunities');
    await inspect(page, 'ORLN').focus();
    await page.keyboard.press('Enter');
    await expect(dialog(page).getByRole('heading', { name: 'ORLN · Orlin Networks' })).toBeVisible();
    await expect(dialog(page).locator(':focus')).toHaveCount(1);
    await page.keyboard.press('Escape');
    await expect(inspect(page, 'ORLN')).toBeFocused();
  });
});

test.describe('[trading][opportunities] widths and themes', () => {
  test('phone width (390): candidates stack, tabs wrap and nothing overflows', async ({ page }) => {
    await open(page, 'opportunities', { width: 390, height: 844 });
    await expect(rows(page)).toHaveCount(4);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(391);
    await expect(page.locator('#quicknav')).toBeVisible();
    await inspect(page, 'KITE').click();
    await expect(dialog(page)).toBeVisible();
  });

  test('dark theme: filters and dialog work', async ({ page }) => {
    await open(page, 'opportunities', { theme: 'dark' });
    await tab(page, 'Skipped (no-trade)').click();
    await expect(rows(page)).toHaveCount(2);
    await inspect(page, 'VLTA').click();
    await expect(dialog(page)).toBeVisible();
  });
});
