/**
 * The negotiable plan in a real browser (C §9): drag the Stop and Target 2 handles, use the arrow keys, reset, and
 * approve with the selected point. The reference computes its numbers in the browser; the app only selects one of
 * the server's grid points, so the flows compare what the person sees at the same grid prices (49.45, 51.20), not
 * the arithmetic. Every drag is a pointer gesture the browser lays out, which jsdom cannot.
 */
import { expect, test, type Page } from '@playwright/test';
import { openView } from './driver';

const opts = { viewport: { width: 1280, height: 900 }, locale: 'en-US', timezoneId: 'America/New_York' };

const card = (page: Page) => page.locator('.callcard');
const quadText = (page: Page) => card(page).locator('.quad').innerText();

/** drag a handle to the y of `price` in the plot (the mock's fixed 49.30–51.30 scale; the app uses the same range) */
async function dragTo(page: Page, kind: 'stop' | 't2', price: number) {
  const handle = page.locator('#drag-' + kind);
  const plot = page.locator('#tv .plot');
  const [h, p] = [await handle.boundingBox(), await plot.boundingBox()];
  if (!h || !p) throw new Error('no layout for the handle');
  const y = p.y + ((51.3 - price) / 2) * p.height;
  await page.mouse.move(h.x + h.width / 2, h.y + h.height / 2);
  await page.mouse.down();
  await page.mouse.move(h.x + h.width / 2, y, { steps: 8 });
  await page.mouse.up();
}

test.describe('[plan]', () => {
  test('[plan] dragging the stop to 49.45 shows the same terms and the blocking objection as the reference', async ({ browser }) => {
    const [rc, ac] = [await browser.newContext(opts), await browser.newContext(opts)];
    try {
      const [ref, app] = [await rc.newPage(), await ac.newPage()];
      await Promise.all([
        openView(ref, { target: 'ref', route: 'room', view: {}, seed: false, clock: 'fixed' }),
        openView(app, { target: 'app', route: 'room', view: {}, seed: false, clock: 'fixed' }),
      ]);
      for (const page of [ref, app]) {
        await expect(page.locator('#drag-stop')).toBeVisible();
        await dragTo(page, 'stop', 49.45);
        await expect(page.locator('#drag-stop')).toHaveAttribute('aria-label', /^Stop at 49\.45\./);
      }
      expect(await quadText(app)).toBe(await quadText(ref));
      await expect(card(app).locator('.issue.block')).toHaveText(await card(ref).locator('.issue.block').innerText());
      await expect(card(app).getByRole('button', { name: /^Approve paper order/ })).toBeDisabled();
      await expect(card(ref).getByRole('button', { name: /^Approve paper order/ })).toBeDisabled();
      // reset in both
      for (const page of [ref, app]) {
        await card(page).getByRole('button', { name: 'Reset to the crew’s plan' }).click();
        await expect(page.locator('#drag-stop')).toHaveAttribute('aria-label', /^Stop at 49\.50\./);
      }
      expect(await quadText(app)).toBe(await quadText(ref));
    } finally {
      await rc.close();
      await ac.close();
    }
  });

  test('[plan] arrow keys move Target 2 one grid step; approving the drafted point books it as the plan', async ({ browser }) => {
    // the app runs on its in-page mock (VITE_MOCK=1), so the request body is asserted in the unit tests
    // (src/__tests__/room/approve-override.test.tsx); here the person's view is checked end to end
    const ac = await browser.newContext(opts);
    try {
      const app = await ac.newPage();
      await openView(app, { target: 'app', route: 'room', view: {}, seed: false, clock: 'fixed' });
      await app.locator('#drag-t2').focus();
      await app.keyboard.press('ArrowUp');
      await app.keyboard.press('ArrowUp');
      await expect(app.locator('#drag-t2')).toHaveAttribute('aria-label', /^Target 2 at 51\.20\./);
      await dragTo(app, 'stop', 49.6);
      await expect(app.locator('#drag-stop')).toHaveAttribute('aria-label', /^Stop at 49\.60\./);
      await expect(card(app).locator('.quad em').first()).toHaveText('crew proposed $49.50');
      await card(app).getByRole('button', { name: /^Approve paper order/ }).click();
      await expect(app.getByText(/You approved the paper order at/)).toBeVisible();
      await expect(app.locator('#drag-stop')).toHaveCount(0);
      await expect(app.locator('.ladder')).toContainText('51.20');
    } finally {
      await ac.close();
    }
  });
});
