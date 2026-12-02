import { expect, test, type Page } from '@playwright/test';
import { announce, dialog, envSwitch, goto, hash, open, setEnv, toast } from './helpers';

const ROUTES = [
  'desk', 'opportunities', 'room', 'orders', 'receipts', 'mandates', 'guard', 'models', 'studio',
  'strategies', 'lab', 'performance', 'providers', 'brokers', 'golive', 'settings', 'audit',
];
const NAMES = [
  'Desk', 'Opportunities', 'Agent Room', 'Positions & orders', 'Trade receipts', 'Mandates', 'Safety controls',
  'Model routing', 'Agent Studio', 'Strategy library', 'Evaluation lab', 'Performance',
  'Providers & API', 'Broker connections', 'Live access', 'Workspace settings', 'Activity log',
];
const ready = (page: Page, route: string) => page.locator(route === 'room' ? '#roomLive' : '#main h1').first();

test.describe('[shell] rail', () => {
  test('17 links in three groups, in order, with the current page marked', async ({ page }) => {
    await open(page, 'desk');
    await expect(page.locator('#nav .navgroup')).toHaveText(['Trading', 'Agents & research', 'Administration']);
    const links = page.locator('#nav a.navlink');
    await expect(links).toHaveCount(17);
    await expect(links.locator('.navlabel')).toHaveText(NAMES);
    for (let i = 0; i < 17; i++) await expect(links.nth(i)).toHaveAttribute('href', '#' + ROUTES[i]);
    await expect(page.locator('#nav [aria-current="page"]')).toHaveCount(1);
    await expect(page.locator('#nav [aria-current="page"]')).toHaveAttribute('href', '#desk');
    for (let i = 0; i < 17; i++) {
      await links.nth(i).click();
      await expect.poll(() => hash(page)).toBe('#' + ROUTES[i]);
      await expect(links.nth(i)).toHaveAttribute('aria-current', 'page');
      await expect(page.locator('#nav [aria-current="page"]')).toHaveCount(1);
      await expect(page.locator('#crumb')).toHaveText(NAMES[i]!);
      await expect(page).toHaveTitle(NAMES[i] + ' · Ennead AI');
      await expect(ready(page, ROUTES[i]!)).toBeVisible();
    }
  });

  test('the brand link goes to the desk', async ({ page }) => {
    await open(page, 'audit');
    await page.getByRole('link', { name: 'Ennead AI home' }).click();
    await expect.poll(() => hash(page)).toBe('#desk');
  });

  test('pending badge on Agent Room and the decisions chip appear, link to the room and clear after a decision', async ({ page }) => {
    await open(page, 'desk');
    const badge = page.locator('#nav a[href="#room"] .count');
    await expect(badge).toHaveText('1');
    await expect(badge).toHaveAttribute('aria-label', '1 waiting');
    const chip = page.getByRole('link', { name: '1 decision waiting' });
    await expect(chip).toHaveAttribute('href', '#room');
    await chip.click();
    await expect.poll(() => hash(page)).toBe('#room');
    await page.getByRole('button', { name: /^Decline/ }).click();
    await expect(toast(page)).toHaveText('Declined · no order was sent');
    await expect(badge).toHaveCount(0);
    await expect(page.getByRole('link', { name: /decision.* waiting/ })).toHaveCount(0);
  });

  test('crew chip links to the Agent Room and the clock chip follows the run', async ({ page }) => {
    test.setTimeout(60_000);
    await open(page, 'desk');
    const crew = page.getByRole('link', { name: /^Agent crew: \d+ working\. Open Agent Room$/ });
    await expect(crew).toHaveAttribute('href', '#room');
    const clock = page.locator('.top .chip', { hasText: /ET$/ });
    await expect(clock).toHaveText(/^\d\d:\d\d ET$/);
    const before = (await clock.textContent())!;
    await crew.click();
    await expect.poll(() => hash(page)).toBe('#room');
    await page.getByRole('button', { name: /^Approve paper order/ }).click();
    const speed = page.locator('#tspeed');
    for (let i = 0; i < 2; i++) if (!/4×/.test((await speed.getAttribute('aria-label')) ?? '')) await speed.click();
    await expect(clock).not.toHaveText(before, { timeout: 20_000 });
    const after = (await clock.textContent())!;
    expect(after > before).toBe(true);
  });
});

test.describe('[shell] top bar and environment', () => {
  test('theme toggle applies, persists across a reload and works in both books', async ({ page }) => {
    await open(page, 'desk');
    const html = page.locator('html');
    await expect(html).toHaveAttribute('data-theme', 'light');
    await page.getByRole('button', { name: 'Switch to dark theme' }).click();
    await expect(html).toHaveAttribute('data-theme', 'dark');
    await expect(page.getByRole('button', { name: 'Switch to light theme' })).toBeVisible();
    await page.reload();
    await expect(page.locator('#main h1').first()).toBeVisible();
    await expect(html).toHaveAttribute('data-theme', 'dark');
    await setEnv(page, 'Live');
    await expect(html).toHaveAttribute('data-theme', 'dark');
    await page.getByRole('button', { name: 'Switch to light theme' }).click();
    await expect(html).toHaveAttribute('data-theme', 'light');
    await setEnv(page, 'Paper');
    await expect(html).toHaveAttribute('data-theme', 'light');
    await page.reload();
    await expect(page.locator('#main h1').first()).toBeVisible();
    await expect(html).toHaveAttribute('data-theme', 'light');
  });

  test('the selected book survives a reload (no flash of the paper book)', async ({ page }) => {
    await open(page, 'desk');
    await envSwitch(page, 'Live').click();
    await expect(envSwitch(page, 'Live')).toHaveAttribute('aria-pressed', 'true');
    await page.reload();
    await expect(envSwitch(page, 'Live')).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('.livestrip')).toBeVisible();
    await expect(page.locator('body')).toHaveClass(/is-live/);
    await envSwitch(page, 'Paper').click();
    await page.reload();
    await expect(envSwitch(page, 'Paper')).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('.livestrip')).toHaveCount(0);
  });

  test('Paper/Live switch: live strip, locked banner with its link, toast and live region, back to Paper', async ({ page }) => {
    await open(page, 'desk');
    await expect(envSwitch(page, 'Paper')).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('.livestrip')).toHaveCount(0);
    await expect(page.locator('body')).not.toHaveClass(/is-live/);
    await envSwitch(page, 'Live').click();
    await expect(envSwitch(page, 'Live')).toHaveAttribute('aria-pressed', 'true');
    await expect(envSwitch(page, 'Paper')).toHaveAttribute('aria-pressed', 'false');
    await expect(page.locator('body')).toHaveClass(/is-live/);
    await expect(toast(page)).toHaveText('Live book · same screens, same controls');
    await expect(announce(page)).toHaveAttribute('aria-live', 'polite');
    await expect(announce(page)).toHaveText('Switched to the live book');
    await expect(page.locator('.livestrip')).toContainText('LIVE');
    await expect(page.locator('.livestrip')).toContainText('You are in the live book.');
    const banner = page.locator('#main .attn-item', { hasText: 'Live trading is locked' });
    await expect(banner).toContainText('Every screen works the same here, but nothing can be started or approved until you finish live access setup.');
    await banner.getByRole('link', { name: 'Set up live access' }).click();
    await expect.poll(() => hash(page)).toBe('#golive');
    await expect(page.locator('#main .attn-item', { hasText: 'Live trading is locked' })).toHaveCount(0); // not on Live access itself
    await envSwitch(page, 'Paper').click();
    await expect(toast(page)).toHaveText('Paper book · simulated cash');
    await expect(announce(page)).toHaveText('Switched to the paper book');
    await expect(page.locator('.livestrip')).toHaveCount(0);
    await expect(page.locator('body')).not.toHaveClass(/is-live/);
    // the toast clears by itself
    await expect(toast(page)).toBeHidden({ timeout: 8_000 });
  });

  test('every screen renders in the locked live book, with the banner on all but Live access', async ({ page }) => {
    test.setTimeout(90_000);
    await open(page, 'desk');
    await setEnv(page, 'Live');
    for (const r of ROUTES) {
      await goto(page, r);
      await expect(ready(page, r), r).toBeVisible();
      await expect(page.locator('#main'), r).not.toContainText('Loading…');
      await expect(page.locator('#main .attn-item', { hasText: 'Live trading is locked' }), r).toHaveCount(r === 'golive' ? 0 : 1);
      await expect(page.locator('.livestrip'), r).toBeVisible();
    }
    await setEnv(page, 'Paper');
    await expect(page.locator('#main .attn-item', { hasText: 'Live trading is locked' })).toHaveCount(0);
  });
});

test.describe('[shell] Ask the desk', () => {
  test('opens from the button, answers a screen name with a link, and returns focus on Escape', async ({ page }) => {
    await open(page, 'desk');
    const opener = page.locator('button.cmd');
    await expect(opener).toHaveText('Ask the deskCtrl K');
    await opener.focus();
    await opener.press('Enter');
    await expect(dialog(page)).toBeVisible();
    await expect(page.locator('#dialogTitle')).toHaveText('Ask the desk');
    const input = page.getByRole('textbox', { name: 'Ask the desk' });
    await expect(input).toBeFocused();
    await input.fill('log');
    await input.press('Enter');
    await expect(dialog(page).locator('#askThread .aska .body p')).toHaveText('Here you go:');
    await dialog(page).getByRole('link', { name: 'Activity log' }).click();
    await expect(dialog(page)).toBeHidden();
    await expect.poll(() => hash(page)).toBe('#audit');
    await expect(page.locator('#crumb')).toHaveText('Activity log');
    await opener.click();
    await expect(dialog(page)).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(dialog(page)).toBeHidden();
    await expect(opener).toBeFocused();
  });

  for (const key of ['Control+k', 'Meta+k']) {
    test(`${key} opens Ask from any screen; a chip answers from the server`, async ({ page }) => {
      await open(page, 'settings');
      await page.keyboard.press(key);
      await expect(dialog(page)).toBeVisible();
      await expect(page.getByRole('textbox', { name: 'Ask the desk' })).toBeFocused();
      await dialog(page).getByRole('button', { name: 'What needs me?' }).click();
      await expect(dialog(page).locator('#askThread .aska .who')).toHaveText('Coordinator');
      await expect(dialog(page).locator('#askThread .aska').getByRole('link', { name: 'Open the Desk' })).toBeVisible();
    });
  }

  test('"approve it" offers no approve control; the seeded decision is still waiting', async ({ page }) => {
    await open(page, 'desk');
    await page.locator('.fab').click();
    const input = page.getByRole('textbox', { name: 'Ask the desk' });
    await input.fill('approve it');
    await input.press('Enter');
    await expect(dialog(page).locator('#askThread .aska .body p')).toHaveText('I cannot approve or decline for you. That decision is always yours.');
    await expect(dialog(page).locator('#askThread [data-do="approve"], #askThread [data-do="decline"]')).toHaveCount(0);
    await page.keyboard.press('Escape');
    await expect(page.locator('.top .chip.attn')).toHaveText('1 decision waiting');
  });
});

test.describe('[shell] routing, skip link, widths', () => {
  test('an unknown hash falls back to the desk; back and forward follow the history', async ({ page }) => {
    await open(page, 'desk');
    await goto(page, 'orders');
    await goto(page, 'mandates');
    await page.goBack();
    await expect.poll(() => hash(page)).toBe('#orders');
    await expect(page.locator('#nav [aria-current="page"]')).toHaveAttribute('href', '#orders');
    await page.goForward();
    await expect.poll(() => hash(page)).toBe('#mandates');
    await expect(page.locator('#crumb')).toHaveText('Mandates');
    await page.evaluate(() => (location.hash = 'no-such-screen'));
    await expect(page.locator('#crumb')).toHaveText('Desk');
    await expect(page.locator('#nav [aria-current="page"]')).toHaveAttribute('href', '#desk');
    await expect(page.locator('#main h1').first()).toBeVisible();
  });

  test('skip link is the first tab stop, shows on focus and moves focus to the main region', async ({ page }) => {
    await open(page, 'desk');
    await page.keyboard.press('Tab');
    const skip = page.getByRole('link', { name: 'Skip to content' });
    await expect(skip).toBeFocused();
    await expect(skip).toBeInViewport();
    await page.keyboard.press('Enter');
    await expect(page.locator('#main')).toBeFocused();
    expect(await hash(page)).toBe('#desk');
  });

  test('tablet width: the rail collapses to icons but keeps the 17 links and the titles', async ({ page }) => {
    await page.setViewportSize({ width: 1000, height: 800 });
    await open(page, 'desk');
    await expect(page.locator('#nav')).toBeVisible();
    await expect(page.locator('#nav .navlabel').first()).toBeHidden();
    await expect(page.locator('#nav .brand b')).toBeHidden();
    await expect(page.locator('#quicknav')).toBeHidden();
    const links = page.locator('#nav a.navlink');
    await expect(links).toHaveCount(17);
    const width = await page.locator('#nav').evaluate((el) => el.getBoundingClientRect().width);
    expect(width).toBeLessThan(100);
    await expect(links.nth(8)).toHaveAttribute('title', 'Agent Studio');
    await links.nth(8).click();
    await expect.poll(() => hash(page)).toBe('#studio');
    await expect(links.nth(8)).toHaveAttribute('aria-current', 'page');
  });

  test('phone width: rail hidden, bottom nav with four links and More, badge, All screens dialog', async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 800 });
    await open(page, 'desk');
    await expect(page.locator('#nav')).toBeHidden();
    const qn = page.locator('#quicknav');
    await expect(qn).toBeVisible();
    await expect(qn.locator('a')).toHaveText([/Desk/, /Ideas/, /Agents/, /Positions/]);
    await expect(qn.getByRole('button', { name: 'More' })).toBeVisible();
    await expect(qn.locator('a[href="#room"] .badge')).toHaveText('1');
    await expect(qn.locator('a[href="#desk"]')).toHaveAttribute('aria-current', 'page');
    await qn.getByRole('link', { name: /Ideas/ }).click();
    await expect.poll(() => hash(page)).toBe('#opportunities');
    await expect(qn.locator('a[href="#opportunities"]')).toHaveAttribute('aria-current', 'page');
    const more = qn.getByRole('button', { name: 'More' });
    await more.click();
    await expect(page.locator('#dialogTitle')).toHaveText('All screens');
    await expect(dialog(page).locator('a.palitem')).toHaveCount(17);
    await expect(dialog(page).locator('.eyebrow')).toHaveText(['Trading', 'Agents & research', 'Administration']);
    await page.keyboard.press('Escape');
    await expect(dialog(page)).toBeHidden();
    await expect(more).toBeFocused();
    await more.click();
    await dialog(page).getByRole('link', { name: 'Model routing' }).click();
    await expect.poll(() => hash(page)).toBe('#models');
    await expect(dialog(page)).toBeHidden();
    await expect(more).toHaveAttribute('aria-current', 'page');
    await expect(qn.locator('a[aria-current]')).toHaveCount(0);
    // top bar chips that are hidden on a phone
    await expect(page.locator('.top .crumb')).toBeHidden();
    await expect(page.locator('.top a.crew')).toBeHidden();
  });

  test('phone width: theme and environment switches stay reachable', async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 800 });
    await open(page, 'desk');
    await page.getByRole('button', { name: 'Switch to dark theme' }).click();
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
    await setEnv(page, 'Live');
    await expect(page.locator('#main .attn-item', { hasText: 'Live trading is locked' })).toBeVisible();
  });
});
