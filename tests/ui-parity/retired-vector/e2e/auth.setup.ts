/** Signs in once through the one-use setup link and waits for the seeded run to be ready. */
import { expect, test } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { AUTH_STATE, SETUP_TOKEN_FILE } from './env';

test('sign in on a fresh install', async ({ page }) => {
  const token = readFileSync(SETUP_TOKEN_FILE, 'utf8').trim();
  await page.goto('/setup?token=' + encodeURIComponent(token));
  await expect(page.locator('#main h1')).toBeVisible();
  const me = await (await page.request.get('/v1/me')).json();
  const account = me.accounts.find((a: { environment: string }) => a.environment === 'paper').account_id;
  await expect
    .poll(
      async () => {
        const runs = await (await page.request.get(`/v1/accounts/${account}/runs`)).json();
        return runs.items?.find((r: { display_id: string }) => r.display_id === 'R-1042')?.status;
      },
      { timeout: 30_000 },
    )
    .toBe('Review ready');
  await page.context().storageState({ path: AUTH_STATE });
});
