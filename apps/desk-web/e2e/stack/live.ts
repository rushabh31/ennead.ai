/** Live-access steps shared by the live specs of both phases (not a spec file: specs import it). */
import type { Page } from '@playwright/test';
import { expect, expectToast, LIVE_INPUT, liveAccess, liveStep, nav, response, setBook, step, toastMark } from './stack';

/** Steps 1, 2, 3 and 4 done, with what was typed, after a reload. */
export async function expectSteps(page: Page): Promise<void> {
  const access = await liveAccess(page);
  for (const key of ['broker', 'paper_proof', 'limits', 'authority']) expect(step(access, key).done, `step ${key} done`).toBe(true);
  await expect(liveStep(page, 'Connect a broker')).toHaveClass(/done/);
  // the step's line is the server's summary when it sends one
  await expect(liveStep(page, 'Connect a broker')).toContainText(step(access, 'broker').summary ?? LIVE_INPUT.alias);
  await expect(liveStep(page, 'Prove it on paper')).toContainText(/\d+ closed paper trades? reconciled · net [+−]\$[\d,]+\.\d{2}/);
  await expect(liveStep(page, 'Set live limits')).toContainText('$1,000.00 allocation · $10.00 per trade · $25.00 gap · $50.00 per day');
  await expect(liveStep(page, 'Choose authority')).toContainText('Review every proposal · expires at the end of this session');
  await expect(liveStep(page, 'Unlock')).not.toHaveClass(/done/);
}

/** Types GO LIVE and presses Unlock; the server's refusal must be what the step and the toast show. */
export async function tryUnlock(page: Page): Promise<{ status: number; code?: string; message: string }> {
  const unlock = liveStep(page, 'Unlock');
  const button = unlock.getByRole('button', { name: 'Unlock live trading' });
  await expect(button).toBeDisabled();
  // R-H 8: only the exact phrase enables the button, and it is sent as typed (no upper-casing, no trimming)
  const field = unlock.getByLabel('Type GO LIVE to unlock the live book');
  await field.fill('go live');
  await expect(button, 'a lower-case phrase does not enable the unlock').toBeDisabled();
  await field.fill('GO LIVE');
  await expect(button).toBeEnabled();
  const mark = await toastMark(page);
  const [res] = await Promise.all([response(page, 'POST', /^\/v1\/live-access\/unlock$/), button.click()]);
  const body = await res.json().catch(() => ({}));
  expect(res.request().postDataJSON()).toEqual({ confirm: 'GO LIVE' });
  if (res.ok()) throw new Error('unlock succeeded in a stack where it must fail closed: ' + JSON.stringify(body));
  expect(body?.message, 'the refusal carries a message').toBeTruthy();
  await expect(unlock.locator('.notice.bad')).toHaveText(body.message);
  await expectToast(page, mark, body.message);
  await expect(liveStep(page, 'Unlock')).not.toHaveClass(/done/);
  return { status: res.status(), code: body?.code, message: body.message };
}

/** The live screens show no order, receipt or approval of a live order. */
export async function expectNoLiveOrderClaims(page: Page): Promise<void> {
  await setBook(page, 'Live');
  const claims = /Live order approved|Live receipt · Alpaca live execution|You approved the live order|Live receipt/;
  await nav(page, 'orders');
  await expect(page.locator('#main .empty')).toHaveText('No live orders yet. Open the Agent Room to review the proposed entry.');
  await expect(page.locator('#main')).not.toContainText(claims);
  await nav(page, 'receipts');
  await expect(page.locator('#main .empty')).toHaveText('A receipt appears when a live position closes or a proposal is declined.');
  await nav(page, 'room');
  await expect(page.locator('#main .empty')).toHaveText('No research runs yet.');
  for (const route of ['desk', 'audit'] as const) {
    await nav(page, route);
    await expect(page.locator('#main')).not.toContainText(claims);
  }
}
