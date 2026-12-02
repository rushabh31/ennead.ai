/** T1 shard S1 (L2, mock world): the Desk decision queue on the v8 contract. Case id = test title prefix. */
import { expect, test, type Page } from '@playwright/test';
import { approveBtn, declineBtn, dialog, go, main, open, pauseAtStatus, switchBook, tick, toast, until } from './h';

const queue = (p: Page) => p.locator('.deskq > :first-child');
const eyebrow = (p: Page) => queue(p).locator('.qhead .eyebrow');
const h1 = (p: Page) => queue(p).locator('.qhead h1');
const announce = (p: Page) => p.locator('#announce');

/** Start a second research run from the Desk and tick until it waits for the person: two decisions queued. */
async function twoDecisions(page: Page): Promise<void> {
  await open(page, 'desk');
  await page.locator('.strip').getByRole('button', { name: 'New research run' }).click();
  await dialog(page).getByRole('button', { name: 'Start the crew' }).click();
  await expect(dialog(page)).toBeHidden();
  await go(page, 'room');
  await until(page, 'Waiting for you', page.locator('#roomLive .runhead'));
  await go(page, 'desk');
  await expect(eyebrow(page)).toHaveText(/^Needs you · [12] of 2$/);
  // selection is kept by key (D-03), so the item shown depends on the visit to the Room: normalise to item 1
  const prev = queue(page).getByRole('button', { name: 'Previous item' });
  if (await prev.isEnabled()) await prev.click();
  await expect(eyebrow(page)).toHaveText('Needs you · 1 of 2');
}

test.describe('[T1][S1] desk queue (mock world)', () => {
  test('[T1][D-02] Next/Prev: counts, focus on Previous, announce only after a change', async ({ page }) => {
    await twoDecisions(page);
    await expect(announce(page)).toHaveText('');
    const prev = queue(page).getByRole('button', { name: 'Previous item' });
    const next = queue(page).getByRole('button', { name: 'Next item' });
    await expect(prev).toBeDisabled();
    await next.focus();
    await next.click();
    await expect(eyebrow(page)).toHaveText('Needs you · 2 of 2');
    await expect(next).toBeDisabled();
    await expect(prev).toBeFocused();
    await expect(announce(page)).toHaveText('Needs you · 2 of 2: Approve or decline a paper order');
  });

  test('[T1][D-06] Flatten position opens the dialog; Escape returns focus to the button', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Partial fill');
    await go(page, 'desk');
    await expect(h1(page)).toHaveText('Shares held without a confirmed stop');
    const flat = queue(page).getByRole('button', { name: 'Flatten position' });
    await flat.focus();
    await flat.click();
    await expect(dialog(page)).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(dialog(page)).toBeHidden();
    await expect(flat).toBeFocused();
  });

  test('[T1][D-07] mandate paused: copy, Resume entries, toast, item gone', async ({ page }) => {
    await open(page, 'room');
    await declineBtn(page).click();
    await go(page, 'mandates');
    await page.getByRole('button', { name: 'Pause new entries' }).click();
    await go(page, 'desk');
    await expect(h1(page)).toHaveText('A mandate is paused');
    await expect(queue(page).locator('.listrow strong')).toContainText('New entries are paused on “');
    await expect(queue(page).locator('.listrow small')).toHaveText('The crew can research but cannot propose orders until you resume it.');
    await queue(page).getByRole('button', { name: 'Resume entries' }).click();
    await expect(toast(page)).toHaveText('Entries resumed');
    // Ennead_10: the empty queue is the autonomous panel (reference line 1275), here for the declined run (line 1285)
    await expect(queue(page).locator('.qhead')).toHaveCount(0);
    await expect(queue(page).getByRole('heading', { level: 2 })).toHaveText('No trade was placed on KITE.');
  });

  // Ennead_10 (reference lines 1275, 1280-1293): with nothing queued the card is `autoPanel(r)`, not the v8 "All clear"
  // card: the authority pill, the run's headline, the limits and "Start a new run" / "Edit limits" / the authority toggle.
  test('[T1][D-11] all clear: the autonomous panel, no h1 or nav, announce only after a change', async ({ page }) => {
    await open(page, 'room');
    await declineBtn(page).click();
    await go(page, 'desk');
    const card = queue(page).locator('section.card.clear');
    await expect(card.locator('.pill')).toHaveText('Review mode · asks before each order'); // a finished run: no "Trading now" pill
    await expect(card.getByRole('heading', { level: 2 })).toHaveText('No trade was placed on KITE.');
    await expect(card.locator('.eyebrow')).toHaveText('The limits you set · the crew cannot trade outside them');
    await expect(card.locator('.quad.quad4 > div')).toHaveCount(4);
    await expect(card.getByRole('button', { name: 'Start a new run' })).toHaveClass(/primary/);
    await expect(card.getByRole('button', { name: 'Edit limits' })).toBeVisible();
    await expect(card.getByRole('button', { name: 'Let the crew trade on its own' })).toBeVisible();
    await expect(queue(page).locator('.qhead')).toHaveCount(0);
    await expect(page.locator('[data-do=deskNav]')).toHaveCount(0);
    await expect(announce(page)).not.toHaveText('All clear. Nothing needs you right now.');
  });

  test('[T1][D-16] watch card: nine cells, next triggers, radar subtitle', async ({ page }) => {
    await open(page, 'desk');
    const watch = page.locator('section.card', { hasText: 'What the crew is watching' });
    await expect(watch.locator('.crewcell')).toHaveCount(9);
    await expect(watch).toContainText('Next triggers');
    await expect(page.locator('.panels')).toContainText('Ranked by risk-adjusted score');
  });

  test('[T1][D-18] See it on the chart routes to the room on that run', async ({ page }) => {
    await open(page, 'desk');
    await queue(page).getByRole('button', { name: 'See it on the chart' }).click();
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#room');
    await expect(approveBtn(page)).toBeVisible();
  });

  test('[T1][D-18] approve from the Desk card: toast, item leaves, next selected', async ({ page }) => {
    await twoDecisions(page);
    await queue(page).getByRole('button', { name: /^Approve paper order/ }).click();
    await expect(toast(page)).toBeVisible();
    await expect(eyebrow(page)).toHaveText('Needs you · 1 of 1');
    await go(page, 'orders');
    await expect(main(page)).toContainText('R-104');
  });

  test('[T1][D-18] decline from the Desk card: item leaves, Room shows declined', async ({ page }) => {
    await twoDecisions(page);
    await queue(page).getByRole('button', { name: /^Decline/ }).click();
    await expect(eyebrow(page)).toHaveText('Needs you · 1 of 1');
    await go(page, 'room');
    await tick(page, 500);
    await expect(page.locator('#roomLive')).toContainText(/Declined/);
  });

  test('[T1][D-18] a draft made in the Room shows the same numbers on the Desk card', async ({ page }) => {
    await open(page, 'room');
    await page.locator('button#drag-stop').focus();
    await page.keyboard.press('ArrowUp');
    const stopRow = (p: Page) => p.locator('section.callcard').locator('text=/Stop trigger/').locator('..');
    const room = await stopRow(page).first().innerText();
    expect(room).toContain('crew proposed');
    await go(page, 'desk');
    const desk = await stopRow(page).first().innerText();
    expect(desk).toBe(room);
    await expect(page.locator('section.callcard')).toContainText('You changed the crew’s plan.');
  });

  test('[T1][X-01] live book locked: strip, title, locked item, new run refuses, card disabled', async ({ page }) => {
    await open(page, 'desk');
    await switchBook(page, 'Live');
    await expect(page.locator('.strip .stat', { hasText: 'Live equity' })).toBeVisible();
    await expect(main(page).locator('.attn-item')).toContainText('Live trading is locked');
    await expect(h1(page)).toHaveText('Approve or decline a live order');
    await expect(page.locator('section.callcard').getByRole('button').first()).toBeDisabled();
    await expect(page.locator('section.callcard')).toContainText('Live trading is locked:');
    await expect(page.getByText('GO LIVE')).toHaveCount(0);
    await page.locator('.strip').getByRole('button', { name: 'New research run' }).click();
    await expect(toast(page)).toHaveText('Live trading is locked. Finish live access setup first.');
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#golive');
  });
});
