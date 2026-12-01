/**
 * Live approval of a strategy version (round 1, R3-6), on the contract's shape: GET /v1/strategy-approvals lists the
 * versions with `live_eligible` and this workspace's latest approval event; approve takes the exact phrase
 * `APPROVE <id>` and the content digest the user was shown; withdraw takes a reason.
 */
import { expect, test, type Page } from '@playwright/test';
import { dialog, open, toast } from './helpers';

const form = (page: Page) => dialog(page).getByRole('form', { name: 'Live approval' });
type Call = { operation: string; body: unknown; headers: Record<string, string> };
const calls = (page: Page, op: string) =>
  page.evaluate((o) => (window as unknown as { __deskMock: { calls: Call[] } }).__deskMock.calls.filter((c) => c.operation === o), op);
const fail = (page: Page, op: string, status: number, code: string, message: string) =>
  page.evaluate(
    ([o, s, c, m]) =>
      (window as unknown as { __deskMock: { failNext: (op: string, s: number, c: string, m: string) => void } }).__deskMock.failNext(o as string, s as number, c as string, m as string),
    [op, status, code, message] as const,
  );

async function openCard(page: Page, i = 0) {
  await open(page, 'strategies');
  await page.locator(`[data-do="strategy"][data-arg="${i}"]`).click();
  await expect(form(page).locator('.row', { hasText: 'Live trading' })).toBeVisible();
  const label = (await form(page).locator('label.field > span').textContent()) ?? '';
  return /^Type (APPROVE \S+) to approve$/.exec(label)![1]!;
}

test.describe('[config][strategies] live approval', () => {
  test('an unreviewed version is not live-eligible; approving needs the exact phrase and sends the digest shown', async ({ page }) => {
    const phrase = await openCard(page);
    await expect(form(page).locator('.row', { hasText: 'Live trading' })).toContainText('Not eligible');
    await expect(form(page).locator('.row', { hasText: 'Manifest' })).toContainText('Not approved · reviewer unreviewed');
    await expect(form(page).locator('.row', { hasText: 'Workspace approval' })).toContainText('None');
    const approve = form(page).getByRole('button', { name: 'Approve for live' });
    await expect(approve).toBeDisabled();
    await form(page).getByLabel(/^Type APPROVE /).fill(phrase.toLowerCase());
    await expect(approve).toBeDisabled();
    await form(page).getByLabel(/^Type APPROVE /).fill(phrase);
    await approve.click();
    await expect(toast(page)).toHaveText('Approved for live entries');
    await expect(form(page).locator('.row', { hasText: 'Live trading' })).toContainText('Eligible');
    await expect(form(page).locator('.row', { hasText: 'Approved by' })).toContainText(/ · Nov 20/);
    const [call] = await calls(page, 'approveStrategyVersion');
    const list = await calls(page, 'listStrategyApprovals');
    expect(list.length).toBeGreaterThan(0);
    expect(call!.body).toMatchObject({ confirm: phrase });
    expect((call!.body as { content_digest: string }).content_digest).toBeTruthy();
    expect(call!.headers['idempotency-key']).toMatch(/^[0-9a-f-]{36}$/);
  });

  test('withdrawing sends a reason and leaves the version not eligible', async ({ page }) => {
    const phrase = await openCard(page);
    await form(page).getByLabel(/^Type APPROVE /).fill(phrase);
    await form(page).getByRole('button', { name: 'Approve for live' }).click();
    await expect(toast(page)).toHaveText('Approved for live entries');
    await form(page).getByRole('button', { name: 'Withdraw approval' }).click();
    await expect(toast(page)).toHaveText('Live approval withdrawn');
    await expect(form(page).locator('.row', { hasText: 'Withdrawn by' })).toBeVisible();
    await expect(form(page).locator('.row', { hasText: 'Live trading' })).toContainText('Not eligible');
    const [w] = await calls(page, 'withdrawStrategyVersion');
    expect(w!.body).toEqual({ reason: 'Withdrawn from the strategy library' });
  });

  test('an approval of an older manifest is shown as void and the version is not eligible', async ({ page }) => {
    const phrase = await openCard(page);
    await form(page).getByLabel(/^Type APPROVE /).fill(phrase);
    await form(page).getByRole('button', { name: 'Approve for live' }).click();
    await expect(toast(page)).toHaveText('Approved for live entries');
    // the manifest changes on the server after the approval
    await page.evaluate(() => {
      const w = (window as unknown as { __deskMock: { world: { strategies: { content_digest: string }[] } } }).__deskMock.world;
      w.strategies[0]!.content_digest = 'sha256:' + 'b'.repeat(64);
    });
    await page.keyboard.press('Escape');
    await page.locator('[data-do="strategy"][data-arg="0"]').click();
    await expect(form(page)).toContainText('This approval is void: the manifest changed after it was approved.');
    await expect(form(page).locator('.row', { hasText: 'Live trading' })).toContainText('Not eligible');
    await expect(form(page).getByRole('button', { name: 'Approve for live' })).toBeVisible();
  });

  for (const [status, code, message] of [
    [409, 'CONFLICT', 'The manifest changed since you reviewed it. Review the current version.'],
    [409, 'CONFLICT', 'A quarantined version cannot be approved.'],
    [403, 'FORBIDDEN', 'You need the strategy:approve scope.'],
  ] as const)
    test(`a ${status} refusal shows the server message: ${message}`, async ({ page }) => {
      const phrase = await openCard(page, 1);
      await fail(page, 'approveStrategyVersion', status, code, message);
      await form(page).getByLabel(/^Type APPROVE /).fill(phrase);
      await form(page).getByRole('button', { name: 'Approve for live' }).click();
      await expect(form(page)).toContainText(message);
      await expect(form(page).locator('.row', { hasText: 'Live trading' })).toContainText('Not eligible');
    });
});
