/** Safety controls: pause / resume all entries, cancel working order, flatten, automatic guards, revoke live authority. */
import { expect, test, type Page } from '@playwright/test';
import { approveBtn, dialog, go, main, open, pauseAtStatus, pickerLabel, playBtn, switchBook, toast, unlockLive } from './h';

const slab = (p: Page, title: string) => main(p).locator('section.slab', { hasText: title });
const pauseBtn = (p: Page) => main(p).locator('[data-do="guardPause"]');
const cancelBtn = (p: Page) => main(p).locator('[data-do="guardCancel"]');
const flattenBtn = (p: Page) => main(p).locator('[data-do="flatten"]');
const revokeBtn = (p: Page) => main(p).locator('[data-do="liveRevoke"]');
const sw = (p: Page, title: string) => p.getByRole('switch', { name: title });
const GUARD_TITLES = [
  'Daily loss ceiling reached', 'Market data older than 5 seconds', 'A required agent times out',
  'Shares held without a confirmed stop', 'Live authority expires',
];

test.describe('[trading][guard] layout', () => {
  test('four slabs with Stops / Leaves copy and the five automatic guards', async ({ page }) => {
    await open(page, 'guard');
    await expect(main(page).getByRole('heading', { level: 1 })).toHaveText('Safety controls');
    await expect(main(page)).toContainText('Four controls with four different effects, acting on the paper book.');
    await expect(main(page).locator('section.slab')).toHaveCount(4);
    await expect(slab(page, 'Pause new entries')).toContainText('Any new order from the crew, on every mandate in this book.');
    await expect(slab(page, 'Pause new entries')).toContainText('Open positions and their stops keep working.');
    await expect(slab(page, 'Cancel working orders')).toContainText('Unfilled orders still resting at the gateway.');
    await expect(slab(page, 'Flatten everything')).toContainText('Mandates stay active for the next run.');
    await expect(slab(page, 'Revoke live authority')).toContainText('Positions are not sold. Paper is unaffected.');
    await expect(main(page)).toContainText('These act without waiting for a model or for you, in both books');
    for (const t of GUARD_TITLES) await expect(sw(page, t)).toBeVisible();
    await expect(main(page).getByRole('switch')).toHaveCount(5);
  });

  test('initially: pause is "Pause all entries" (danger), cancel / flatten / revoke are disabled', async ({ page }) => {
    await open(page, 'guard');
    await expect(pauseBtn(page)).toHaveText('Pause all entries');
    await expect(pauseBtn(page)).toHaveClass(/danger/);
    await expect(cancelBtn(page)).toBeDisabled();
    await expect(flattenBtn(page)).toBeDisabled();
    await expect(revokeBtn(page)).toBeDisabled();
  });
});

test.describe('[trading][guard] pause and resume all entries', () => {
  test('pause: toast, button becomes primary "Resume entries"; every mandate shows Paused; approval is blocked', async ({ page }) => {
    await open(page, 'guard');
    await pauseBtn(page).click();
    await expect(toast(page)).toHaveText('New entries paused. Open positions keep their protection.');
    await expect(pauseBtn(page)).toHaveText('Resume entries');
    await expect(pauseBtn(page)).toHaveClass(/primary/);
    await go(page, 'mandates');
    await expect(main(page).locator('section.card.pad .pill').first()).toHaveText('Paused');
    await expect(main(page).getByRole('button', { name: 'Resume entries' })).toBeVisible();
    await go(page, 'room');
    await expect(approveBtn(page)).toBeDisabled();
    await expect(page.locator('.roomside')).toContainText(/paused/i);
    // v8: the Desk has no "Active mandates" card; its "Needs you" queue (one item at a time, the waiting decision first)
    // lists the paused entries as its next item
    await go(page, 'desk');
    await expect(main(page)).toContainText('Needs you · 1 of 2');
    await main(page).getByRole('button', { name: 'Next item' }).click();
    await expect(main(page).locator('.listrow', { hasText: 'New entries are paused' })).toBeVisible();
  });

  test('resume: toast, approval allowed again, mandates Active; state survives a reload in both directions', async ({ page }) => {
    await open(page, 'guard');
    await pauseBtn(page).click();
    await page.reload();
    await expect(pauseBtn(page)).toHaveText('Resume entries');
    await pauseBtn(page).click();
    await expect(toast(page)).toHaveText('Entries resumed');
    await expect(pauseBtn(page)).toHaveText('Pause all entries');
    await page.reload();
    await expect(pauseBtn(page)).toHaveText('Pause all entries');
    await go(page, 'room');
    await expect(approveBtn(page)).toBeEnabled();
  });

  test('pausing here and resuming one mandate on Mandates agree with each other', async ({ page }) => {
    await open(page, 'guard');
    await pauseBtn(page).click();
    await go(page, 'mandates');
    await main(page).getByRole('button', { name: 'Resume entries' }).click();
    await go(page, 'guard');
    await expect(pauseBtn(page)).toHaveText('Pause all entries');
  });

  test('a mandate paused on Mandates makes this screen offer "Resume entries"', async ({ page }) => {
    await open(page, 'mandates');
    await main(page).getByRole('button', { name: 'Pause new entries' }).click();
    await go(page, 'guard');
    await expect(pauseBtn(page)).toHaveText('Resume entries');
  });

  test('pausing leaves the open position running and protected', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Open');
    await go(page, 'guard');
    await pauseBtn(page).click();
    await go(page, 'orders');
    await expect(main(page).locator('tbody tr').first()).toContainText('Open');
    await expect(main(page).locator('tbody tr').first().locator('td').nth(4)).toHaveText('40');
  });

  test('the pause is recorded in the activity log', async ({ page }) => {
    await open(page, 'guard');
    await pauseBtn(page).click();
    await go(page, 'audit');
    await expect(main(page)).toContainText(/Paused all new entries|paused/i);
  });
});

test.describe('[trading][guard] cancel working order', () => {
  test('enabled only while the entry is working; cancelling declines the run before any fill', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Accepted');
    await go(page, 'guard');
    await expect(cancelBtn(page)).toBeEnabled();
    await cancelBtn(page).click();
    await expect(toast(page)).toHaveText('Cancel requested for 1 working order.');
    await expect(cancelBtn(page)).toBeDisabled();
    await go(page, 'room');
    expect(await pickerLabel(page)).toMatch(/R-1042 · (Declined|Canceled|Cancelled)$/);
    await expect(page.locator('#roomLive .runhead .stat').filter({ hasText: 'Position' })).toContainText('Flat');
    await expect(approveBtn(page)).toHaveCount(0);
  });

  test('after cancelling the order journal has no open exposure and the cash is released', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Accepted');
    // v8: the reservation is the "Reserved" stat of the Desk's "Account at a glance" strip
    await go(page, 'desk');
    await expect(page.locator('[aria-label="Account at a glance"] .stat', { hasText: 'Reserved' }).locator('b')).toHaveText('$2,003.00');
    await go(page, 'guard');
    await cancelBtn(page).click();
    await expect(toast(page)).toHaveText('Cancel requested for 1 working order.');
    await go(page, 'orders');
    await expect(main(page).locator('tbody tr')).toHaveCount(0);
    await go(page, 'desk');
    const stat = (label: string) => page.locator('[aria-label="Account at a glance"] .stat', { hasText: label }).locator('b');
    await expect(stat('Reserved')).toHaveText('$0.00');
    await expect(stat('Available')).toHaveText('$25,884.60');
  });

  test('the cancelled run has a Declined receipt that says the order was cancelled before any fill', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Accepted');
    await go(page, 'guard');
    await cancelBtn(page).click();
    await expect(toast(page)).toHaveText('Cancel requested for 1 working order.');
    await go(page, 'receipts');
    const row = main(page).locator('tbody tr').first();
    await expect(row).toContainText('R-1042');
    await expect(row).toContainText('Declined');
    await row.getByRole('button', { name: 'Open receipt' }).click();
    await expect(dialog(page)).toContainText('You cancelled the working order before any fill.');
    await expect(dialog(page).locator('.row', { hasText: 'Shares ordered' })).toContainText('0');
  });

  test('cancel is disabled once shares are held (partial fill) and while only a proposal awaits', async ({ page }) => {
    await open(page, 'guard');
    await expect(cancelBtn(page)).toBeDisabled();
    await go(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Partial fill');
    await go(page, 'guard');
    await expect(cancelBtn(page)).toBeDisabled();
  });

  test('cancel survives a reload (run stays cancelled)', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Accepted');
    await go(page, 'guard');
    await cancelBtn(page).click();
    await expect(toast(page)).toHaveText('Cancel requested for 1 working order.');
    await page.reload();
    await expect(cancelBtn(page)).toBeDisabled();
    await go(page, 'room');
    expect(await pickerLabel(page)).toMatch(/Declined|Cancel/);
  });
});

test.describe('[trading][guard] flatten everything', () => {
  test('enabled once shares are held; opens the review; flatten closes the trade and disables it again', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Open');
    await go(page, 'guard');
    await expect(flattenBtn(page)).toBeEnabled();
    await flattenBtn(page).click();
    await expect(dialog(page).getByRole('heading', { name: 'Flatten KITE position' })).toBeVisible();
    await dialog(page).getByRole('button', { name: 'Keep position' }).click();
    await expect(flattenBtn(page)).toBeEnabled();
    await flattenBtn(page).click();
    await dialog(page).getByRole('button', { name: 'Flatten now' }).click();
    await expect(dialog(page).getByRole('heading', { name: 'R-1042 · Closed' })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(flattenBtn(page)).toBeDisabled();
    await go(page, 'mandates');
    await expect(main(page).locator('section.card.pad .pill').first()).toHaveText('Active');
  });

  test('disabled while the entry is only working (nothing held)', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Accepted');
    await go(page, 'guard');
    await expect(flattenBtn(page)).toBeDisabled();
  });
});

test.describe('[trading][guard] automatic guards', () => {
  test('defaults in the paper book: all five are on', async ({ page }) => {
    await open(page, 'guard');
    for (const t of GUARD_TITLES) await expect(sw(page, t)).toHaveAttribute('aria-checked', 'true');
  });

  test('each switch flips with the pointer, persists after reload, and flips back', async ({ page }) => {
    await open(page, 'guard');
    for (const t of GUARD_TITLES) {
      await sw(page, t).click();
      await expect(sw(page, t)).toHaveAttribute('aria-checked', 'false');
    }
    await page.reload();
    for (const t of GUARD_TITLES) await expect(sw(page, t)).toHaveAttribute('aria-checked', 'false');
    await sw(page, GUARD_TITLES[0]!).click();
    await expect(sw(page, GUARD_TITLES[0]!)).toHaveAttribute('aria-checked', 'true');
    await page.reload();
    await expect(sw(page, GUARD_TITLES[0]!)).toHaveAttribute('aria-checked', 'true');
    await expect(sw(page, GUARD_TITLES[1]!)).toHaveAttribute('aria-checked', 'false');
  });

  test('switches work with the keyboard (Space and Enter)', async ({ page }) => {
    await open(page, 'guard');
    const s = sw(page, GUARD_TITLES[2]!);
    await s.focus();
    await page.keyboard.press('Space');
    await expect(s).toHaveAttribute('aria-checked', 'false');
    // focus must stay on the switch so the next key press still reaches it
    await expect(s).toBeFocused();
    await page.keyboard.press('Enter');
    await expect(s).toHaveAttribute('aria-checked', 'true');
  });

  test('guard changes are recorded in the activity log', async ({ page }) => {
    await open(page, 'guard');
    await sw(page, GUARD_TITLES[0]!).click();
    await expect(sw(page, GUARD_TITLES[0]!)).toHaveAttribute('aria-checked', 'false');
    await go(page, 'audit');
    await expect(main(page)).toContainText(/Automatic guards changed/i);
  });

  test('the paper book switches are independent of the live book switches', async ({ page }) => {
    await open(page, 'guard');
    await sw(page, GUARD_TITLES[0]!).click();
    await expect(sw(page, GUARD_TITLES[0]!)).toHaveAttribute('aria-checked', 'false');
    await switchBook(page, 'Live');
    await expect(sw(page, GUARD_TITLES[0]!)).toHaveAttribute('aria-checked', 'true');
    await switchBook(page, 'Paper');
    await expect(sw(page, GUARD_TITLES[0]!)).toHaveAttribute('aria-checked', 'false');
  });
});

test.describe('[trading][guard] the live book', () => {
  test('three guards are protected (checked, disabled) and two can be switched', async ({ page }) => {
    await open(page, 'guard');
    await switchBook(page, 'Live');
    await expect(main(page)).toContainText('acting on the live book');
    for (const t of [GUARD_TITLES[1]!, GUARD_TITLES[3]!, GUARD_TITLES[4]!]) {
      await expect(sw(page, t)).toBeDisabled();
      await expect(sw(page, t)).toHaveAttribute('aria-checked', 'true');
    }
    for (const t of [GUARD_TITLES[0]!, GUARD_TITLES[2]!]) {
      await expect(sw(page, t)).toBeEnabled();
      await sw(page, t).click();
      await expect(sw(page, t)).toHaveAttribute('aria-checked', 'false');
    }
  });

  test('locked: revoke is disabled; cancel and flatten are disabled; pause all entries works', async ({ page }) => {
    await open(page, 'guard');
    await switchBook(page, 'Live');
    await expect(revokeBtn(page)).toBeDisabled();
    await expect(cancelBtn(page)).toBeDisabled();
    await expect(flattenBtn(page)).toBeDisabled();
    await pauseBtn(page).click();
    await expect(toast(page)).toHaveText('New entries paused. Open positions keep their protection.');
    await expect(pauseBtn(page)).toHaveText('Resume entries');
    await switchBook(page, 'Paper');
    await expect(pauseBtn(page)).toHaveText('Pause all entries');
  });

  test('unlocked: Revoke and lock is enabled, revokes authority, locks the live book again', async ({ page }) => {
    await open(page, 'room');
    await unlockLive(page);
    await go(page, 'guard');
    await switchBook(page, 'Live');
    await expect(revokeBtn(page)).toBeEnabled();
    await revokeBtn(page).click();
    await expect(toast(page)).toHaveText('Live authority revoked. The live book is locked.');
    await expect(revokeBtn(page)).toBeDisabled();
    await go(page, 'room');
    await expect(approveBtn(page, 'live')).toBeDisabled();
    await expect(page.locator('.roomside')).toContainText(/revoked|locked/i);
    await page.reload();
    // the book stays on Live across the reload
    await expect(approveBtn(page, 'live')).toBeDisabled();
  });
});

test.describe('[trading][guard] widths', () => {
  test('phone width (390): slabs stack and every control is reachable', async ({ page }) => {
    await open(page, 'guard', { width: 390, height: 844 });
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(391);
    await expect(pauseBtn(page)).toBeVisible();
    await sw(page, GUARD_TITLES[4]!).scrollIntoViewIfNeeded();
    await expect(sw(page, GUARD_TITLES[4]!)).toBeVisible();
    await expect(page.locator('#quicknav')).toBeVisible();
  });
});
