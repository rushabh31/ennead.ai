/**
 * Client fixes of round 1, end to end on the mock dev server:
 *   R5-3  pause/resume of a book always send {reason} (the server answers 422 without it; so does the mock now)
 *   R5-5  the live lock follows the server: expiry and revoke elsewhere show up, with the server's reason; LIVE_DISABLED
 *         makes the tab re-read live access at once; the armed strip says when the authority expires
 *   R5-8  a lost approve response is checked with the server before an error is shown
 *   R5-10 a missing daily-loss limit is an explicit empty state, never $0.00
 *   R1-13 revoke stays available after the live authority expired
 */
import { expect, test, type Page } from '@playwright/test';
import { approveBtn, dialog, go, main, open, pickerLabel, switchBook, tick, toast, unlockLive, until } from './h';

type Call = { operation: string; body: unknown };
interface DeskMock {
  calls: Call[];
  world: { live: { expiresAt: string | null; unlocked: boolean; revoked: boolean; revokedAt: string | null }; accounts: Record<string, { paused: boolean }> };
  loseResponse: (op: string, status?: number) => void;
  override: (op: string, change: (body: Record<string, unknown>) => unknown) => void;
}
const seam = <T,>(page: Page, f: (m: DeskMock) => T) => page.evaluate(f as never) as Promise<T>;
const calls = (page: Page, op: string) =>
  page.evaluate((o) => (window as unknown as { __deskMock: DeskMock }).__deskMock.calls.filter((c) => c.operation === o).map((c) => c.body), op);
const banner = (p: Page) => main(p).locator('.attn-item', { hasText: 'Live trading is locked' });

test.describe('[trading][fixes] R5-3 pause and resume carry a reason', () => {
  test('Pause all entries, then Resume entries on a mandate: both send {reason} and the book is open again', async ({ page }) => {
    await open(page, 'guard');
    await page.getByRole('button', { name: 'Pause all entries' }).click();
    await expect(toast(page)).toHaveText('New entries paused. Open positions keep their protection.');
    await go(page, 'mandates');
    await main(page).getByRole('button', { name: 'Resume entries' }).first().click();
    await expect(toast(page)).toHaveText('Entries resumed');
    expect(await calls(page, 'pauseAccount')).toEqual([{ reason: 'Paused from Safety controls' }]);
    expect(await calls(page, 'resumeAccount')).toEqual([{ reason: 'Resumed entries from the desk' }]);
    expect(await page.evaluate(() => (window as unknown as { __deskMock: DeskMock }).__deskMock.world.accounts.paper!.paused)).toBe(false);
    await expect(main(page).getByRole('button', { name: 'Pause new entries' }).first()).toBeVisible();
  });
});

test.describe('[trading][fixes] R5-5 the live lock follows the server', () => {
  test('armed: the live strip says when the live authority expires', async ({ page }) => {
    await open(page, 'room');
    await unlockLive(page);
    await switchBook(page, 'Live');
    await expect(page.locator('.livestrip')).toContainText('Live authority expires 16:00 ET.');
  });

  test('R5-7: while a live run moves, live access is re-read on its own 15 s beat, not with the run poll', async ({ page }) => {
    await open(page, 'room');
    await unlockLive(page);
    await switchBook(page, 'Live');
    await go(page, 'room');
    await approveBtn(page, 'live').click();
    await dialog(page).getByRole('checkbox').check();
    await dialog(page).getByRole('button', { name: 'Approve live order' }).click();
    await expect(dialog(page)).toBeHidden();
    await expect.poll(() => pickerLabel(page)).toMatch(/^L-2001 · (Accepted|Partial fill|Open)$/);
    const count = async () => ((await calls(page, 'getMe')).length + (await calls(page, 'getLiveAccess')).length);
    const before = await count();
    const summaries = (await calls(page, 'getAccountSummary')).length;
    await tick(page, 10_000);
    // the run poll did run (FIX4-RATE: every 10 s while a run moves, plus a summary read when the stream reports a
    // fill) while live access was read at most once each
    expect((await calls(page, 'getAccountSummary')).length - summaries).toBeGreaterThanOrEqual(1);
    expect((await count()) - before).toBeLessThanOrEqual(2);
  });

  test('an authority that expires elsewhere locks the live book within one poll, with the server reason', async ({ page }) => {
    await open(page, 'room');
    await unlockLive(page);
    await switchBook(page, 'Live');
    await go(page, 'room');
    await expect(approveBtn(page, 'live')).toBeEnabled();
    await expect(banner(page)).toHaveCount(0);
    await seam(page, () => {
      (window as unknown as { __deskMock: DeskMock }).__deskMock.world.live.expiresAt = '2026-11-20T15:00:00Z';
    });
    await tick(page, 16_000);
    await expect(banner(page)).toBeVisible();
    await expect(banner(page)).toContainText('Live authority has expired. Unlock again to trade live.');
    await expect(page.locator('.livestrip')).not.toContainText('Live authority expires');
    // R1-13: the expired authority can still be revoked
    await go(page, 'guard');
    await expect(main(page).locator('[data-do="liveRevoke"]')).toBeEnabled();
    await main(page).locator('[data-do="liveRevoke"]').click();
    await expect(toast(page)).toHaveText('Live authority revoked. The live book is locked.');
    await expect(main(page).locator('[data-do="liveRevoke"]')).toBeDisabled();
    await expect(banner(page)).toContainText('Live trading was revoked. Unlock again to trade live.');
  });

  test('a LIVE_DISABLED answer re-reads live access at once: the banner appears without waiting for the poll', async ({ page }) => {
    await open(page, 'room');
    await unlockLive(page);
    await switchBook(page, 'Live');
    await go(page, 'room');
    await approveBtn(page, 'live').click();
    await dialog(page).getByRole('checkbox').check();
    // revoked in another tab, after this one read the terms
    await seam(page, () => {
      const live = (window as unknown as { __deskMock: DeskMock }).__deskMock.world.live;
      live.unlocked = false;
      live.revoked = true;
      live.revokedAt = '2026-11-20T15:11:00Z';
    });
    const reads = (await calls(page, 'getLiveAccess')).length;
    await page.clock.pauseAt(new Date(await page.evaluate(() => Date.now())));
    await dialog(page).getByRole('button', { name: 'Approve live order' }).click();
    await expect(dialog(page)).toContainText('Live trading was revoked. Unlock again to trade live.');
    // the clock is paused: no poll ran, the refusal itself triggered the re-read
    await expect.poll(async () => (await calls(page, 'getLiveAccess')).length).toBeGreaterThan(reads);
    await page.keyboard.press('Escape');
    await expect(banner(page)).toContainText('Live trading was revoked. Unlock again to trade live.');
  });
});

test.describe('[trading][fixes] R5-8 a lost approve response', () => {
  test('the approval landed but its response was lost: the desk asks the server and the run moves on, no error', async ({ page }) => {
    await open(page, 'room');
    await seam(page, () => (window as unknown as { __deskMock: DeskMock }).__deskMock.loseResponse('approveDecision'));
    await approveBtn(page).click();
    await expect.poll(() => pickerLabel(page)).toMatch(/^R-1042 · (Accepted|Partial fill|Open)$/);
    expect((await calls(page, 'getDecision')).length).toBe(1);
    await expect(page.getByText('Could not reach the desk')).toHaveCount(0);
  });

  test('a 502 after the approval landed is treated the same way', async ({ page }) => {
    await open(page, 'room');
    await seam(page, () => (window as unknown as { __deskMock: DeskMock }).__deskMock.loseResponse('approveDecision', 502));
    await approveBtn(page).click();
    await expect.poll(() => pickerLabel(page)).toMatch(/^R-1042 · (Accepted|Partial fill|Open)$/);
    expect((await calls(page, 'getDecision')).length).toBe(1);
  });
});

test.describe('[trading][fixes] R5-10 no money invented by the UI', () => {
  test('a summary without a daily-loss limit shows an explicit empty state instead of $0.00', async ({ page }) => {
    await open(page, 'desk');
    await seam(page, () =>
      (window as unknown as { __deskMock: DeskMock }).__deskMock.override('getAccountSummary', (b) => ({ ...b, daily_loss: null })),
    );
    await tick(page, 16_000);
    // v8: the headroom is the "Loss headroom today" stat of the "Account at a glance" strip (the KPI card and its
    // "No daily loss limit reported" line are gone); without a limit it is an explicit dash, never an invented $0.00
    const stat = page.locator('[aria-label="Account at a glance"] .stat', { hasText: 'Loss headroom today' });
    await expect(stat.locator('b')).toHaveText('—');
    await expect(stat).not.toContainText('$0.00');
  });
});

test.describe('[trading][fixes] unlock refusals stay on the step', () => {
  test('GO LIVE refused with 409 (the Alpaca live account allows shorting): the server text is shown in the stepper; a retry unlocks', async ({ page }) => {
    await open(page, 'room');
    // unlockLive's steps (the paper proof needs a closed trade), with the refusal injected before GO LIVE
    await approveBtn(page).click();
    await until(page, 'Position closed.');
    await tick(page, 3000);
    await go(page, 'golive');
    await page.getByLabel('Account alias').fill('Main live account');
    await page.getByLabel('Credential reference').fill('vault:broker/alpaca-live');
    await page.getByRole('button', { name: 'Save connection' }).click();
    await page.getByRole('button', { name: 'Save live limits' }).click();
    await page.getByRole('button', { name: 'Save authority' }).click();
    const message = 'The Alpaca live account allows short selling. Turn shorting off in the Alpaca dashboard, then unlock again.';
    await page.evaluate(
      (m) => (window as unknown as { __deskMock: { failNext: (op: string, s: number, c: string, m: string) => void } }).__deskMock.failNext('unlockLiveAccess', 409, 'CONFLICT', m),
      message,
    );
    await page.getByLabel('Type GO LIVE to unlock the live book').fill('GO LIVE');
    await page.getByRole('button', { name: 'Unlock live trading' }).click();
    await expect(main(page).locator('.notice.bad', { hasText: message })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Unlock live trading' })).toBeVisible();
    const [unlock] = await calls(page, 'unlockLiveAccess');
    expect(unlock).toEqual({ confirm: 'GO LIVE' });
    await page.getByRole('button', { name: 'Unlock live trading' }).click();
    await expect(page.getByRole('button', { name: 'Unlock live trading' })).toHaveCount(0);
  });
});
