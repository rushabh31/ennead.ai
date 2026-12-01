/** Shared steps of the behaviour specs. Selectors are roles, names and visible copy taken from the reference. */
import { expect, type Locator, type Page } from '@playwright/test';
import { openView, type ViewState } from './driver';
import { FIXED_TIME, type Route, type Target } from './env';

/** Opens `route` with a fake clock that is paused, so nothing advances unless `tick` is called. */
export async function start(page: Page, target: Target, route: Route = 'room', view: ViewState = {}): Promise<void> {
  await openView(page, { target, route, view, seed: target === 'ref' && Object.keys(view).length > 0, clock: 'install' });
  // The app's mock backend and React scheduler need timers: only the reference is frozen, the app's clock keeps flowing.
  if (target === 'ref') await page.clock.pauseAt(new Date(FIXED_TIME.getTime() + 60_000));
}

export const tick = (page: Page, ms: number) => page.clock.runFor(ms);
export const dialog = (page: Page) => page.getByRole('dialog');
export const toast = (page: Page) => page.getByRole('status').filter({ hasText: /\S/ }).first();
export const nav = (page: Page) => page.locator('#nav');
export const quicknav = (page: Page) => page.locator('#quicknav');
export const hash = (page: Page) => page.evaluate(() => location.hash);
export const html = (page: Page) => page.locator('html');
export const envSwitch = (page: Page, which: 'Paper' | 'Live') =>
  page.getByRole('group', { name: 'Environment' }).getByRole('button', { name: which });

export async function goto(page: Page, route: Route): Promise<void> {
  await page.evaluate((r) => (location.hash = r), route);
  await expect.poll(() => hash(page)).toBe('#' + route);
}

/** Advance the paused clock in 1.25 s steps until the transcript / page shows `text` (max 40 steps). */
export async function advanceUntil(page: Page, text: string | RegExp): Promise<void> {
  const seen = () => page.locator('#main').getByText(text).first().isVisible();
  for (let i = 0; i < 40 && !(await seen()); i++) await tick(page, 1250);
  await expect(page.locator('#main').getByText(text).first()).toBeVisible();
}

export const approveButton = (page: Page, env: 'paper' | 'live' = 'paper') =>
  page.getByRole('button', { name: env === 'paper' ? /^Approve paper order/ : /^Review live order/ });
export const declineButton = (page: Page) => page.getByRole('button', { name: /^Decline/ });

/** Approve the seeded proposal in the Agent Room and play it to the close (paper). */
export async function approveAndClose(page: Page): Promise<void> {
  await approveButton(page).click();
  await advanceUntil(page, 'Position closed.');
  await tick(page, 3000);
}

export async function openReceiptFor(page: Page, run: RegExp | string): Promise<Locator> {
  await goto(page, 'receipts');
  const row = page.getByRole('row').filter({ hasText: run });
  await row.getByRole('button', { name: 'Open receipt' }).click();
  return dialog(page);
}

/** The five Live access steps. Needs one closed paper trade (step 2), see `approveAndClose`. */
export async function completeLiveAccess(page: Page): Promise<void> {
  await goto(page, 'golive');
  await page.getByLabel('Account alias').fill('Main live account');
  await page.getByLabel('Credential reference').fill('vault:broker/alpaca-live');
  await page.getByRole('button', { name: 'Save connection' }).click();
  await page.getByRole('button', { name: 'Save live limits' }).click();
  await page.getByRole('button', { name: 'Save authority' }).click();
  await page.getByLabel('Type GO LIVE to unlock the live book').fill('GO LIVE');
  await page.getByRole('button', { name: 'Unlock live trading' }).click();
}
