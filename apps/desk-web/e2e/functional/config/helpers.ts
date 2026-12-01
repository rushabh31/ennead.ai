/** Shared steps of the `config` functional specs. Every test gets a fresh browser context, so a fresh mock world. */
import { expect, type Page } from '@playwright/test';
import { appUrl } from '../../env';

export const toast = (page: Page) => page.locator('#toast');
export const announce = (page: Page) => page.locator('#announce');
export const dialog = (page: Page) => page.locator('#dialog');
export const envSwitch = (page: Page, which: 'Paper' | 'Live') =>
  page.getByRole('group', { name: 'Environment' }).getByRole('button', { name: which });
export const hash = (page: Page) => page.evaluate(() => location.hash);

/** Opens a screen of the app (mock world is new unless the page already holds one) and waits for its heading. */
export async function open(page: Page, route: string): Promise<void> {
  await page.goto(appUrl() + '#' + route);
  await expect(page.locator(ready(route)).first()).toBeVisible();
}

/** What shows a screen is up: the Agent Room's live view; v8's Desk has no h1 (its "Account at a glance" strip); else the h1. */
const ready = (route: string) => (route === 'room' ? '#roomLive' : route === 'desk' ? '#main [aria-label="Account at a glance"]' : '#main h1');

export async function goto(page: Page, route: string): Promise<void> {
  await page.evaluate((r) => (location.hash = r), route);
  await expect.poll(() => hash(page)).toBe('#' + route);
  // the Agent Room and the v8 Desk have no h1
  await expect(page.locator(ready(route)).first()).toBeVisible();
}

/** Switch the rail's link by its visible name (rail is visible at desktop widths). */
export const rail = (page: Page, name: string) => page.locator('#nav').getByRole('link', { name, exact: true });

export async function setEnv(page: Page, env: 'Paper' | 'Live'): Promise<void> {
  await envSwitch(page, env).click();
  await expect(envSwitch(page, env)).toHaveAttribute('aria-pressed', 'true');
}

/** Approve the seeded paper proposal in the Agent Room and let the mock play it to Closed (4x speed). */
export async function closePaperTrade(page: Page): Promise<void> {
  await goto(page, 'room');
  const approve = page.getByRole('button', { name: /^Approve paper order/ });
  await expect(approve).toBeVisible({ timeout: 25_000 });
  await approve.click();
  const speed = page.locator('#tspeed');
  for (let i = 0; i < 2; i++) if (!/4×/.test((await speed.getAttribute('aria-label')) ?? '')) await speed.click();
  await expect(page.locator('#roomLive .pill', { hasText: /^Closed$/ })).toBeVisible({ timeout: 40_000 });
}

/** Fill in and save the three live steps that are forms. */
export async function saveLiveSteps(page: Page): Promise<void> {
  await page.getByLabel('Account alias').fill('Main live account');
  await page.getByLabel('Credential reference').fill('vault:broker/alpaca-live');
  await page.getByRole('button', { name: 'Save connection' }).click();
  await expect(page.locator('#toast')).toHaveText('Saved');
}

/** Downloads fired by the page (the activity export) as text. */
export async function downloadText(page: Page, click: () => Promise<void>): Promise<{ name: string; text: string }> {
  const [d] = await Promise.all([page.waitForEvent('download'), click()]);
  const path = await d.path();
  const { readFileSync } = await import('node:fs');
  return { name: d.suggestedFilename(), text: readFileSync(path!, 'utf8') };
}
