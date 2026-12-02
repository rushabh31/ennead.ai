/** Desk (v8): the account strip, the decision queue, what the crew is watching, the equity chart and the radar. */
import { expect, test, type Page } from '@playwright/test';
import { approveBtn, declineBtn, dialog, go, main, open, pauseAtStatus, playBtn, switchBook, tick, toast, until } from './h';

const strip = (p: Page) => p.getByRole('region', { name: 'Account at a glance' });
const stat = (p: Page, label: string) => strip(p).locator('.stat', { hasText: label });
const queue = (p: Page) => p.locator('.deskq > :first-child');
const headline = (p: Page) => queue(p).locator('.qhead h1');
const watch = (p: Page) => p.locator('section.card', { hasText: 'What the crew is watching' });
const eq = (p: Page) => p.locator('#eqwrap');
const read = (p: Page) => p.locator('#eqRead');
const tip = (p: Page) => p.locator('#eqTip');

test.describe('[trading][desk] decision queue', () => {
  test('awaiting your call: "Needs you · 1 of 1", the approval title, and the call card opens the room', async ({ page }) => {
    await open(page, 'desk');
    await expect(queue(page)).toContainText('Needs you · 1 of 1');
    await expect(headline(page)).toHaveText('Approve or decline a paper order');
    await expect(queue(page)).toContainText('Why the crew wants this trade');
    await queue(page).getByRole('button', { name: 'See it on the chart' }).click();
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#room');
  });

  test('partial fill: the unprotected item is queued and "Open the trade" goes to the room', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Partial fill');
    await go(page, 'desk');
    await expect(headline(page)).toHaveText('Shares held without a confirmed stop');
    await queue(page).getByRole('button', { name: 'Open the trade' }).click();
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#room');
  });

  // Ennead_10: an empty queue shows the autonomous panel (reference line 1275 `else main=autoPanel(r)`), whose
  // headline for a declined run is "No trade was placed on KITE." and whose first action is "Start a new run" (1285, 1292)
  test('after declining the only proposal the panel says no trade was placed; "Start a new run" opens the dialog', async ({ page }) => {
    await open(page, 'room');
    await declineBtn(page).click();
    await go(page, 'desk');
    await expect(queue(page).getByRole('heading', { level: 2 })).toHaveText('No trade was placed on KITE.');
    await queue(page).getByRole('button', { name: 'Start a new run' }).click();
    await expect(dialog(page).getByRole('heading', { name: 'Start a research run' })).toBeVisible();
  });

  // Ennead_10 reference line 1286: "The crew holds N KITE and is managing it. <P&L> so far."; 1292: "Watch it live"
  test('in play: the panel says what the crew holds and "Watch it live" opens the room', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Open');
    await go(page, 'desk');
    await expect(queue(page).getByRole('heading', { level: 2 })).toHaveText(/^The crew holds 40 KITE and is managing it\. [+−]\$\d+\.\d\d so far\.$/);
    await queue(page).getByRole('button', { name: 'Watch it live' }).click();
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#room');
  });

  test('a paused mandate is queued with "Resume entries"', async ({ page }) => {
    // decide the seeded proposal first, so the paused mandate is the only item
    await open(page, 'room');
    await declineBtn(page).click();
    await go(page, 'mandates');
    await page.getByRole('button', { name: 'Pause new entries' }).click();
    await go(page, 'desk');
    await expect(queue(page)).toContainText('A mandate is paused');
    await expect(queue(page).getByRole('button', { name: 'Resume entries' })).toBeVisible();
  });

  test('live book (locked): the decision title names the live book and the locked banner is shown', async ({ page }) => {
    await open(page, 'desk');
    await switchBook(page, 'Live');
    await expect(main(page).locator('.attn-item')).toContainText('Live trading is locked');
    await expect(stat(page, 'Live equity')).toBeVisible();
  });
});

test.describe('[trading][desk] account strip', () => {
  test('the strip at the start: equity, available, reserved, net after all costs and loss headroom', async ({ page }) => {
    await open(page, 'desk');
    await expect(strip(page).locator('.stat')).toHaveCount(5);
    await expect(stat(page, 'Paper equity')).toContainText('$25,884.60');
    await expect(stat(page, 'Available')).toContainText('$25,884.60');
    await expect(stat(page, 'Reserved')).toContainText('$0.00');
    await expect(stat(page, 'Net after all costs')).toContainText('+$0.00');
    await expect(stat(page, 'Loss headroom today')).toContainText('$100.00');
    await expect(strip(page).getByRole('button', { name: 'New research run' })).toBeVisible();
  });

  test('cash is reserved while the entry works and released as it fills', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Accepted');
    await go(page, 'desk');
    await expect(stat(page, 'Reserved')).toContainText('$2,003.00');
    await expect(stat(page, 'Available')).toContainText('$23,881.60');
    await go(page, 'room');
    await playBtn(page).click();
    await pauseAtStatus(page, 'Partial fill');
    await go(page, 'desk');
    await expect(stat(page, 'Reserved')).not.toContainText('$0.00');
  });

  test('a closed trade moves equity and net after all costs; reserved returns to zero', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await until(page, 'Position closed.');
    await go(page, 'desk');
    await expect(stat(page, 'Net after all costs').locator('b')).toHaveText('+$26.40');
    await expect(stat(page, 'Net after all costs').locator('b')).toHaveClass(/pos/);
    await expect(stat(page, 'Paper equity')).toContainText('$25,912.00');
    await expect(stat(page, 'Reserved')).toContainText('$0.00');
  });

  test('a declined proposal changes nothing on the strip', async ({ page }) => {
    await open(page, 'room');
    await declineBtn(page).click();
    await go(page, 'desk');
    await expect(stat(page, 'Paper equity')).toContainText('$25,884.60');
  });

  test('the strip survives a reload after a closed trade', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await until(page, 'Position closed.');
    await go(page, 'desk');
    await page.reload();
    await expect(stat(page, 'Net after all costs').locator('b')).toHaveText('+$26.40');
  });
});

test.describe('[trading][desk] equity chart', () => {
  test('ranges: 1M is selected, 1W and 3M change the series and aria range', async ({ page }) => {
    await open(page, 'desk');
    const btn = (k: string) => page.getByRole('group', { name: 'Time range' }).getByRole('button', { name: k });
    await expect(btn('1M')).toHaveAttribute('aria-pressed', 'true');
    await expect(eq(page)).toHaveAttribute('aria-valuemax', '29');
    await expect(read(page)).toContainText('since Oct 22');
    await btn('1W').click();
    await expect(btn('1W')).toHaveAttribute('aria-pressed', 'true');
    await expect(btn('1M')).toHaveAttribute('aria-pressed', 'false');
    await expect(eq(page)).toHaveAttribute('aria-valuemax', '6');
    await expect(read(page)).toContainText('since Nov 14');
    await btn('3M').click();
    await expect(eq(page)).toHaveAttribute('aria-valuemax', '64');
    await expect(read(page)).toContainText('since Sep 17');
    await btn('1M').click();
    await expect(eq(page)).toHaveAttribute('aria-valuemax', '29');
  });

  test('the readout shows the latest equity, "now" and the change since the first day', async ({ page }) => {
    await open(page, 'desk');
    await expect(read(page)).toContainText('$25,884.60');
    await expect(read(page)).toContainText('now · since Oct 22');
    await expect(read(page)).toContainText(/▲ \+\$717\.33 \(\+2\.85%\)/);
    await expect(eq(page)).toHaveAttribute('role', 'slider');
    await expect(eq(page)).toHaveAttribute('aria-label', /Paper account equity by day\. Use the arrow keys to inspect a day, Enter to pin a comparison point\./);
    await expect(eq(page)).toHaveAttribute('aria-valuenow', '29');
    await expect(page.locator('#eqHint')).toContainText('Hover or use ← → to inspect a day. Click to pin a comparison point.');
    await expect(tip(page)).toBeHidden();
  });

  test('hover: the readout, tooltip and cursor line follow the pointer; leaving restores "now"', async ({ page }) => {
    await open(page, 'desk');
    // v8 puts the chart below the queue: bring it into view before measuring it
    await eq(page).scrollIntoViewIfNeeded();
    const box = (await eq(page).boundingBox())!;
    await page.mouse.move(box.x + box.width * 0.5, box.y + box.height * 0.5);
    await expect(tip(page)).toBeVisible();
    await expect(tip(page)).toContainText(/on the day/);
    await expect(read(page)).toContainText(/on [A-Z][a-z]{2} \d\d · since Oct 22/);
    await expect(page.locator('#eqLine')).toBeVisible();
    const mid = await eq(page).getAttribute('aria-valuenow');
    expect(Number(mid)).toBeGreaterThan(10);
    expect(Number(mid)).toBeLessThan(20);
    await page.mouse.move(box.x + 2, box.y + box.height * 0.5);
    await expect(eq(page)).toHaveAttribute('aria-valuenow', '0');
    await expect(read(page)).toContainText('on Oct 22');
    await page.mouse.move(1, 1);
    await expect(tip(page)).toBeHidden();
    await expect(read(page)).toContainText('now · since Oct 22');
  });

  test('keyboard: arrows, Home, End, PageUp, PageDown, Escape', async ({ page }) => {
    await open(page, 'desk');
    await eq(page).focus();
    const now = async () => Number(await eq(page).getAttribute('aria-valuenow'));
    expect(await now()).toBe(29);
    await page.keyboard.press('ArrowLeft');
    expect(await now()).toBe(28);
    await expect(tip(page)).toBeVisible();
    await page.keyboard.press('ArrowLeft');
    expect(await now()).toBe(27);
    await page.keyboard.press('ArrowRight');
    expect(await now()).toBe(28);
    await page.keyboard.press('Home');
    expect(await now()).toBe(0);
    await page.keyboard.press('ArrowLeft');
    expect(await now()).toBe(0);
    await page.keyboard.press('PageUp');
    expect(await now()).toBe(5);
    await page.keyboard.press('PageDown');
    expect(await now()).toBe(0);
    await page.keyboard.press('End');
    expect(await now()).toBe(29);
    await page.keyboard.press('ArrowRight');
    expect(await now()).toBe(29);
    await page.keyboard.press('PageDown');
    expect(await now()).toBe(24);
    await expect(eq(page)).toHaveAttribute('aria-valuetext', /^Nov \d\d, \$[\d,]+\.\d\d$/);
    await page.keyboard.press('Escape');
    await expect(tip(page)).toBeHidden();
    await expect(read(page)).toContainText('now');
    await page.keyboard.press('Home');
    await expect(read(page)).toContainText('on Oct 22');
    await eq(page).blur();
    await expect(tip(page)).toBeHidden();
  });

  test('pin a comparison point with Enter, compare against it, clear it with the button', async ({ page }) => {
    await open(page, 'desk');
    await eq(page).focus();
    for (let i = 0; i < 10; i++) await page.keyboard.press('ArrowLeft');
    await page.keyboard.press('Enter');
    await expect(page.locator('#eqAnchor')).toBeVisible();
    await expect(page.getByRole('button', { name: 'Clear comparison point' })).toBeVisible();
    await expect(page.locator('#eqHint')).not.toContainText('Hover or use');
    await page.keyboard.press('End');
    await expect(read(page)).toContainText(/since Nov \d\d/);
    await expect(read(page)).not.toContainText('since Oct 22');
    await page.getByRole('button', { name: 'Clear comparison point' }).click();
    await expect(page.locator('#eqAnchor')).toBeHidden();
    await expect(page.locator('#eqHint')).toContainText('Hover or use ← → to inspect a day.');
  });

  test('pin with Space and toggle it off with Space on the same day', async ({ page }) => {
    await open(page, 'desk');
    await eq(page).focus();
    await page.keyboard.press('ArrowLeft');
    await page.keyboard.press('Space');
    await expect(page.locator('#eqAnchor')).toBeVisible();
    await page.keyboard.press('Space');
    await expect(page.locator('#eqAnchor')).toBeHidden();
  });

  test('pin with the pointer: click pins, a click on another day moves it, a click on the same day clears it', async ({ page }) => {
    await open(page, 'desk');
    // v8 puts the chart below the queue: bring it into view before measuring it
    await eq(page).scrollIntoViewIfNeeded();
    const box = (await eq(page).boundingBox())!;
    const at = (f: number) => [box.x + box.width * f, box.y + box.height / 2] as const;
    await page.mouse.click(...at(0.3));
    await expect(page.locator('#eqAnchor')).toBeVisible();
    const left1 = await page.locator('#eqAnchor').evaluate((e) => (e as HTMLElement).style.left);
    await page.mouse.click(...at(0.6));
    const left2 = await page.locator('#eqAnchor').evaluate((e) => (e as HTMLElement).style.left);
    expect(left2).not.toBe(left1);
    await page.mouse.click(...at(0.6));
    await expect(page.locator('#eqAnchor')).toBeHidden();
  });

  test('the pinned point is dropped when the range changes', async ({ page }) => {
    await open(page, 'desk');
    // v8 puts the chart below the queue: bring it into view before measuring it
    await eq(page).scrollIntoViewIfNeeded();
    const box = (await eq(page).boundingBox())!;
    await page.mouse.click(box.x + box.width * 0.3, box.y + box.height / 2);
    await expect(page.locator('#eqAnchor')).toBeVisible();
    await page.getByRole('group', { name: 'Time range' }).getByRole('button', { name: '1W' }).click();
    await expect(page.locator('#eqAnchor')).toBeHidden();
    await expect(page.locator('#eqHint')).toContainText('Hover or use');
  });

  test('the live book chart is named for the live account', async ({ page }) => {
    await open(page, 'desk');
    await switchBook(page, 'Live');
    await expect(eq(page)).toHaveAttribute('aria-label', /^Live account equity by day/);
    await expect(main(page)).toContainText('Live account equity · illustrative history');
  });
});

test.describe('[trading][desk] radar, crew feed and mandates', () => {
  test('the radar ranks the top three with score, state and an Inspect button', async ({ page }) => {
    await open(page, 'desk');
    const radar = page.locator('section.card', { hasText: 'Opportunity radar' });
    await expect(radar).toContainText('Ranked by risk-adjusted score');
    const rows = radar.locator('.opp');
    await expect(rows).toHaveCount(3);
    await expect(rows.nth(0)).toContainText('KITE');
    await expect(rows.nth(0)).toContainText('Event continuation v5'); // deviation strategy-version-label (rulings §13)
    await expect(rows.nth(0)).toContainText(/\+18 bp/i);
    await expect(rows.nth(0)).toContainText('Eligible');
    await expect(rows.nth(2)).toContainText('VLTA');
    await expect(rows.nth(2)).toContainText('Skipped');
    await expect(radar.getByRole('button', { name: /Inspect/ })).toHaveCount(3);
  });

  test('Inspect on a radar row opens the candidate dialog; "View all" goes to Opportunities', async ({ page }) => {
    await open(page, 'desk');
    const radar = page.locator('section.card', { hasText: 'Opportunity radar' });
    await radar.locator('.opp').nth(1).getByRole('button', { name: /Inspect/ }).click();
    await expect(dialog(page).getByRole('heading', { name: 'ORLN · Orlin Networks' })).toBeVisible();
    await page.keyboard.press('Escape');
    await radar.getByRole('link', { name: 'View all' }).click();
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#opportunities');
    await expect(page).toHaveTitle('Opportunities · Ennead AI');
  });

  test('"What the crew is watching" shows the run, the nine roles and the next triggers', async ({ page }) => {
    await open(page, 'desk');
    await expect(watch(page)).toContainText('R-1042 · Review ready');
    await expect(watch(page).locator('.crewcell')).toHaveCount(9);
    await expect(watch(page)).toContainText('Next triggers');
    await go(page, 'room');
    await approveBtn(page).click();
    await until(page, 'Position closed.');
    await go(page, 'desk');
    await expect(watch(page)).toContainText('R-1042 · Closed');
  });

  test('"Agent Room" on the watch card opens the room', async ({ page }) => {
    await open(page, 'desk');
    await watch(page).getByRole('link', { name: 'Agent Room' }).click();
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#room');
  });
});

test.describe('[trading][desk] themes and widths', () => {
  for (const theme of ['light', 'dark'] as const) {
    test(`${theme}: strip, queue and chart render and the chart is operable`, async ({ page }) => {
      await open(page, 'desk', { theme });
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(strip(page).locator('.stat')).toHaveCount(5);
      await expect(headline(page)).toBeVisible();
      await eq(page).focus();
      await page.keyboard.press('ArrowLeft');
      await expect(tip(page)).toBeVisible();
    });
  }

  test('phone width (390): the strip fits, the queue is reachable, the bottom nav and the Ask button are shown', async ({ page }) => {
    await open(page, 'desk', { width: 390, height: 844 });
    await expect(page.locator('#quicknav')).toBeVisible();
    await expect(page.locator('.fab')).toBeVisible();
    await expect(headline(page)).toBeVisible();
    const boxes = await strip(page).locator('.stat').evaluateAll((els) => els.map((e) => e.getBoundingClientRect().width));
    for (const w of boxes) expect(w).toBeLessThan(390);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(391);
    await eq(page).focus();
    await page.keyboard.press('ArrowLeft');
    await expect(tip(page)).toBeVisible();
  });
});
