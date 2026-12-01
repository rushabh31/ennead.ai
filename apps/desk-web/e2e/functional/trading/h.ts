/** Shared helpers of the `trading` functional specs. Each test gets a fresh browser context, so a fresh mock world. */
import { expect, type Locator, type Page } from '@playwright/test';
import { appUrl } from '../../env';

export type R = 'desk' | 'opportunities' | 'room' | 'orders' | 'receipts' | 'mandates' | 'guard' | 'golive' | 'models';

/** Opens a route on the mock dev server. The page clock is installed (it flows on its own) so `tick` can jump it. */
export async function open(page: Page, route: R = 'room', o: { theme?: 'light' | 'dark'; width?: number; height?: number } = {}): Promise<void> {
  if (o.width) await page.setViewportSize({ width: o.width, height: o.height ?? 900 });
  await page.route(/^https:\/\/fonts\.(googleapis|gstatic)\.com\//, (r) => r.abort());
  await page.clock.install({ time: new Date('2026-11-20T15:10:00Z') });
  await page.goto(appUrl() + '#' + route);
  await page.locator('#main > *').first().waitFor({ state: 'visible' });
  await expect(page.locator('body')).not.toContainText('Loading…');
  if (o.theme === 'dark') await page.getByRole('button', { name: 'Switch to dark theme' }).click();
}

export const tick = (page: Page, ms: number) => page.clock.runFor(ms);
/** Moves the in-app route by hash (keeps the mock world and its state). */
export async function go(page: Page, route: R): Promise<void> {
  await page.evaluate((r) => (location.hash = r), route);
  await expect.poll(() => page.evaluate(() => location.hash)).toBe('#' + route);
  await page.locator('#main > *').first().waitFor({ state: 'visible' });
}
export const dialog = (p: Page) => p.getByRole('dialog');
export const toast = (p: Page) => p.getByRole('status').filter({ hasText: /\S/ }).first();
export const main = (p: Page) => p.locator('#main');
export const book = (p: Page, which: 'Paper' | 'Live') => p.getByRole('group', { name: 'Environment' }).getByRole('button', { name: which });
export const approveBtn = (p: Page, env: 'paper' | 'live' = 'paper') =>
  p.getByRole('button', { name: env === 'paper' ? /^Approve paper order/ : /^Review live order/ });
export const declineBtn = (p: Page) => p.getByRole('button', { name: /^Decline/ });
/** The status pill of the Agent Room head. */
export const runPill = (p: Page) => p.locator('#roomLive .runhead .pill, #roomLive .pill').first();

/** Advance the clock in 1.25 s steps until `#main` shows `text`. */
export async function until(page: Page, text: string | RegExp, scope: Locator = page.locator('#main'), steps = 60): Promise<void> {
  const seen = () => scope.getByText(text).first().isVisible();
  for (let i = 0; i < steps && !(await seen()); i++) await tick(page, 1250);
  await expect(scope.getByText(text).first()).toBeVisible();
}

export async function switchBook(page: Page, which: 'Paper' | 'Live'): Promise<void> {
  await book(page, which).click();
  await expect(book(page, which)).toHaveAttribute('aria-pressed', 'true');
}

export async function approveAndRun(page: Page, until_: string | RegExp = 'Position closed.'): Promise<void> {
  await approveBtn(page).click();
  await until(page, until_);
}

/** Unlocks the live book through the UI (needs one closed paper trade). */
export async function unlockLive(page: Page): Promise<void> {
  await go(page, 'room');
  await approveBtn(page).click();
  await until(page, 'Position closed.');
  await tick(page, 3000);
  await go(page, 'golive');
  await page.getByLabel('Account alias').fill('Main live account');
  await page.getByLabel('Credential reference').fill('vault:broker/alpaca-live');
  await page.getByRole('button', { name: 'Save connection' }).click();
  await page.getByRole('button', { name: 'Save live limits' }).click();
  await page.getByRole('button', { name: 'Save authority' }).click();
  await page.getByLabel('Type GO LIVE to unlock the live book').fill('GO LIVE');
  await page.getByRole('button', { name: 'Unlock live trading' }).click();
  await expect(page.getByRole('button', { name: 'Unlock live trading' })).toHaveCount(0);
}

export const picker = (p: Page) => p.locator('#main .roomtop select').first();
/** "R-1042 · Partial fill" style label of the selected run in the Agent Room picker. */
export const pickerLabel = (p: Page) => picker(p).evaluate((s: HTMLSelectElement) => s.selectedOptions[0]?.text ?? '');
export const playBtn = (p: Page) => p.locator('#tplay');

/** Ticks the fake clock 100 ms at a time until the picked run's status is `status`, then pauses the run (stays put). */
export async function pauseAtStatus(page: Page, status: string, opts: { pause?: boolean } = {}): Promise<void> {
  for (let i = 0; i < 800; i++) {
    if ((await pickerLabel(page)).endsWith(status)) break;
    await tick(page, 100);
  }
  expect(await pickerLabel(page)).toMatch(new RegExp(status + '$'));
  if (opts.pause !== false && /^Pause/.test((await playBtn(page).innerText()).trim())) {
    await playBtn(page).click();
    await expect(playBtn(page)).toContainText('Stream live');
  }
}
