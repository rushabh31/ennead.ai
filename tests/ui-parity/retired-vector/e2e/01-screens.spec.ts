/** Every route and dialog of a fresh install: screenshot and `#main` text parity. */
import { expect, test, type Page } from '@playwright/test';
import { names } from '../src/routes';
import { isPrototype, open, replaceCopy, shot, VIEWPORTS } from './parity';

const DIALOGS: { name: string; route: string; open: (page: Page) => Promise<void> }[] = [
  { name: 'review', route: 'room', open: (p) => p.getByRole('button', { name: 'Review entry' }).first().click() },
  { name: 'candidate', route: 'desk', open: (p) => p.getByRole('button', { name: 'Inspect opportunity' }).click() },
  { name: 'mandate', route: 'mandates', open: (p) => p.getByRole('button', { name: 'Edit limits' }).first().click() },
  { name: 'search', route: 'desk', open: (p) => p.locator('[data-do="search"]').click() },
  { name: 'mode', route: 'desk', open: (p) => p.locator('#mode').click() },
  { name: 'more', route: 'desk', open: (p) => p.locator('#quicknav [data-do="more"]').click() },
];

for (const viewport of VIEWPORTS) {
  test.describe(`${viewport.width}x${viewport.height}`, () => {
    test.use({ viewport });

    for (const route of Object.keys(names)) {
      test(route, async ({ page }, info) => {
        await open(page, info, route);
        await shot(page, info, `${route}-${viewport.width}`, undefined, true);
        await replaceCopy(page, info);
        // the C-15 live region is visually hidden and additive; the equity plot's value axis
        // follows real history (tests/ui-parity/DEVIATIONS.md), its date labels are still compared
        const text = await page.locator('#main').evaluate((main) => {
          const hidden = [...main.querySelectorAll<HTMLElement>('.sr[aria-live], svg.chart text[x="1"]')];
          hidden.forEach((el) => (el.style.display = 'none'));
          const value = (main as HTMLElement).innerText;
          hidden.forEach((el) => (el.style.display = ''));
          return value;
        });
        expect.soft(text).toMatchSnapshot(`text-${route}-${viewport.width}.txt`);
      });
    }

    for (const dialog of DIALOGS) {
      test(`dialog ${dialog.name}`, async ({ page }, info) => {
        // the bottom quick navigation only exists on narrow screens
        test.skip(dialog.name === 'more' && viewport.width > 760, 'no More button at this width');
        await open(page, info, dialog.route);
        if (dialog.name === 'more') await expect(page.locator('#quicknav')).toBeVisible();
        await dialog.open(page);
        await expect(page.locator('#dialog')).toHaveAttribute('open', '');
        await expect(page.locator('body')).not.toContainText('Loading…');
        if (!isPrototype(info)) await page.waitForLoadState('networkidle');
        await shot(page, info, `dialog-${dialog.name}-${viewport.width}`);
      });
    }
  });
}
