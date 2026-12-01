/**
 * Both phases. The strategy library as the server lists it, and the Live approval form of a strategy card: the typed
 * phrase must be exact, approve, see it after closing and after a reload, then withdraw (put back in clean-up).
 */
import type { Page } from '@playwright/test';
import { activityMark, apiSession, call, dialog, dialogTitle, expect, expectNewActivity, expectToast, get, idem, nav, note, open, reload, response, test, toastMark } from './stack';

let approvedId: string | undefined;

test.afterAll(async ({ playwright }) => {
  if (!approvedId) return;
  const api = await apiSession(playwright);
  try {
    const list = await get(api, '/v1/strategy-approvals');
    const item = list.items.find((x: { strategy_version_id: string }) => x.strategy_version_id === approvedId);
    if (item?.approval?.action === 'approve' && item.approval.current)
      await call(api, 'POST', `/v1/strategy-versions/${approvedId}/withdraw`, { reason: 'Stack suite clean-up' }, idem());
  } finally {
    await api.dispose();
  }
});

async function openCard(page: Page, name: string, version: string | number): Promise<void> {
  const tile = page
    .locator('#main .tiles > section.card')
    .filter({ has: page.getByRole('heading', { name, exact: true }) })
    .filter({ hasText: `Version ${version} · ` })
    .first();
  await tile.getByRole('button', { name: 'Strategy card' }).click();
  await expect(dialogTitle(page)).toHaveText(`${name} v${version}`);
  await expect(dialog(page).locator('#approvalForm')).toBeVisible();
  await expect(dialog(page).locator('#approvalForm .notice', { hasText: 'Loading…' })).toHaveCount(0);
}

test('approve a strategy version for live with the exact phrase, see it persist, then withdraw it', async ({ page }, t) => {
  const versions = (await get(page, '/v1/strategy-versions')).items as Record<string, any>[];
  const approvals = (await get(page, '/v1/strategy-approvals')).items as Record<string, any>[];
  note(t, 'strategy versions', versions.map((v) => `${v.name} v${v.version} ${v.status}`).join(' | '));
  await open(page, 'strategies');
  await expect(page.locator('#main .tiles > section.card')).toHaveCount(versions.length);

  // a version listed for approval, not quarantined and not approved here yet
  const target = versions.find((v) => {
    const a = approvals.find((x) => x.strategy_version_id === v.strategy_version_id);
    return a && a.status !== 'quarantined' && !(a.approval?.action === 'approve' && a.approval.current);
  });
  expect(target, 'a strategy version that can be approved').toBeTruthy();
  const id = target!.strategy_version_id as string;
  await openCard(page, target!.name, target!.version);

  const form = dialog(page).locator('#approvalForm');
  const label = form.locator('label.field > span').first();
  await expect(label).toHaveText(`Type APPROVE ${id} to approve`);
  const input = form.locator('input[name="confirm"]');
  const submit = form.getByRole('button', { name: 'Approve for live' });
  await expect(submit).toBeDisabled();
  await input.fill(`approve ${id}`);
  await expect(submit).toBeDisabled();
  await input.fill(`APPROVE ${id}`);
  await expect(submit).toBeEnabled();

  const before = await activityMark(page);
  let mark = await toastMark(page);
  const [res] = await Promise.all([response(page, 'POST', /^\/v1\/strategy-versions\/[^/]+\/approve$/), submit.click()]);
  const body = await res.json().catch(() => ({}));
  note(t, 'approve answer', `${res.status()} ${JSON.stringify(body?.approval ?? body)}`);
  expect(res.ok(), `approveStrategyVersion answered ${res.status()}: ${body?.message}`).toBe(true);
  approvedId = id;
  await expectToast(page, mark, 'Approved for live entries');
  await expect(form.locator('.row').filter({ hasText: 'Approved by' })).toBeVisible();
  await expect(form.locator('.row').filter({ hasText: 'Live trading' })).toContainText('Eligible');
  await expect(form.getByRole('button', { name: 'Withdraw approval' })).toBeVisible();

  await reload(page, 'strategies');
  await openCard(page, target!.name, target!.version);
  await expect(form.locator('.row').filter({ hasText: 'Approved by' })).toBeVisible();
  await expect(form.getByRole('button', { name: 'Withdraw approval' })).toBeVisible();

  mark = await toastMark(page);
  const [w] = await Promise.all([response(page, 'POST', /^\/v1\/strategy-versions\/[^/]+\/withdraw$/), form.getByRole('button', { name: 'Withdraw approval' }).click()]);
  expect(w.ok(), `withdrawStrategyVersion answered ${w.status()}`).toBe(true);
  approvedId = undefined;
  await expectToast(page, mark, 'Live approval withdrawn');
  await expect(form.locator('.row').filter({ hasText: 'Withdrawn by' })).toBeVisible();
  await expect(form.getByRole('button', { name: 'Approve for live' })).toBeVisible();
  await dialog(page).getByRole('button', { name: 'Close dialog' }).click();

  await expectNewActivity(page, t, before);
  await nav(page, 'strategies');
});
