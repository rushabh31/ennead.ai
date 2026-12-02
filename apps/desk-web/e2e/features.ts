/**
 * Helpers of the feature-interaction suite (34-features.spec.ts). Both targets are opened in the same matched state
 * (the seeded paper book, R-1042 at Review ready, or the same run after the same clicks) through flows.ts `start`,
 * so an assertion that passes on `ref` and on `app` is the same sentence about the same state.
 */
import { expect, type Locator, type Page } from '@playwright/test';
import { approveAndClose, dialog, start, tick } from './flows';
import type { Route, Target } from './env';

export const TARGETS: readonly Target[] = ['ref', 'app'];

/** Opens `route` on the seeded paper book, waits until the run is at Review ready (the same status on both). */
export async function openReview(page: Page, target: Target, route: Route = 'room'): Promise<void> {
  await start(page, target, route);
  if (route === 'room') {
    await expect(page.locator('#main select').first().locator('option:checked')).toHaveText(/Review ready$/);
    await expect(page.locator('.drag.stop')).toBeVisible();
  }
}

/** Opens the Room, approves the proposal and plays it to Closed (the same clicks on both). */
export async function openClosed(page: Page, target: Target): Promise<void> {
  await openReview(page, target, 'room');
  await approveAndClose(page);
  await expect(page.locator('#roomLive .pill', { hasText: /^Closed$/ })).toBeVisible();
  // The app opens the receipt of a run that closes (Room.tsx onClosed); the reference does not. Close it, so both are on the Room.
  if (target === 'app' && (await dialog(page).count())) {
    await page.keyboard.press('Escape');
    await expect(dialog(page)).toBeHidden();
  }
}

export const roomView = async (page: Page, name: 'Live' | 'Story' | 'Crew' | 'Evidence'): Promise<void> => {
  const b = page.locator('.roomtop .seg').getByRole('button', { name, exact: true });
  await b.click();
  await expect(b).toHaveAttribute('aria-pressed', 'true');
};

/** The text of the call card on the Room (planned loss, objection), whitespace-collapsed. */
export const callCard = (page: Page): Locator => page.locator('.callcard');

export { dialog, tick };
