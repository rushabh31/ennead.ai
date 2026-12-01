/** Keyboard and zoom checks of the app (axe is not installed). */
import { expect, test } from '@playwright/test';
import { open } from './parity';

test('skip link is first, visibly focused, and leads to the main region', async ({ page }, info) => {
  await open(page, info, 'desk');
  await page.keyboard.press('Tab');
  const skip = page.getByRole('link', { name: 'Skip to content' });
  await expect(skip).toBeFocused();
  await expect(skip).toBeInViewport();
  await page.keyboard.press('Enter');
  await expect(page.locator('#main')).toBeFocused();
});

test('keyboard focus is visible', async ({ page }, info) => {
  await open(page, info, 'desk');
  for (let i = 0; i < 25; i++) {
    await page.keyboard.press('Tab');
    const focus = await page.evaluate(() => {
      const el = document.activeElement as HTMLElement;
      const style = getComputedStyle(el);
      return {
        what: el.tagName + ' ' + el.textContent?.slice(0, 40),
        visible:
          (style.outlineStyle !== 'none' && parseFloat(style.outlineWidth) > 0) || style.boxShadow !== 'none',
      };
    });
    expect(focus.visible, focus.what).toBe(true);
  }
});

test('an open dialog traps focus, and Escape returns it', async ({ page }, info) => {
  await open(page, info, 'desk');
  const opener = page.locator('#mode');
  await opener.focus();
  await page.keyboard.press('Enter');
  await expect(page.locator('#dialog')).toHaveAttribute('open', '');
  for (let i = 0; i < 12; i++) {
    await page.keyboard.press(i < 6 ? 'Tab' : 'Shift+Tab');
    // a modal dialog may hand focus to the browser (body), never to the page behind it
    expect(
      await page.evaluate(
        () => document.activeElement === document.body || !!document.activeElement?.closest('#dialog'),
      ),
    ).toBe(true);
  }
  await page.keyboard.press('Escape');
  await expect(page.locator('#dialog')).not.toHaveAttribute('open', '');
  await expect(opener).toBeFocused();
});

test('aria-current follows the route', async ({ page }, info) => {
  await open(page, info, 'desk');
  await expect(page.locator('#nav [aria-current="page"]')).toHaveAttribute('href', '#desk');
  await page.locator('#nav a[href="#orders"]').click();
  await expect(page.locator('#nav [aria-current="page"]')).toHaveCount(1);
  await expect(page.locator('#nav [aria-current="page"]')).toHaveAttribute('href', '#orders');
});

test('desk has no horizontal scroll at 200% zoom', async ({ page }, info) => {
  const overflow = () =>
    page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  // browser zoom halves the CSS viewport
  await page.setViewportSize({ width: 720, height: 450 });
  await open(page, info, 'desk');
  expect(await overflow()).toBeLessThanOrEqual(0);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.evaluate(() => (document.documentElement.style.zoom = '2'));
  expect(await overflow()).toBeLessThanOrEqual(0);
});
