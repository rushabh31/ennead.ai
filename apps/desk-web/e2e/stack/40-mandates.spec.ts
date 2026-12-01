/**
 * Both phases. The mandates of the paper book as the server lists them, an edit of a limit (saved, activated, shown on
 * the tile, the desk strip and the new-run dialog, kept after a reload, then put back) and the per-mandate pause. Never "Create mandate": there
 * is no delete, and a second mandate would change what the new-run dialog picks.
 */
import type { Page } from '@playwright/test';
import { closeDialog, esc, findDeskItem, accounts, activityMark, apiSession, call, dialog, dialogTitle, expect, expectNewActivity, expectToast, get, idem, nav, note, open, reload, response, test, toastMark, usd } from './stack';

const tile = (page: Page, name: string) => page.locator('#main .tiles > section.card').filter({ has: page.getByRole('heading', { name, exact: true }) });

async function editDailyLoss(page: Page, name: string, value: string): Promise<void> {
  await tile(page, name).getByRole('button', { name: 'Edit limits' }).click();
  await expect(dialogTitle(page)).toHaveText('Edit mandate');
  const form = dialog(page).locator('#mandateForm');
  await form.getByLabel('Daily loss ceiling · USD').fill(value);
  const mark = await toastMark(page);
  const [patch] = await Promise.all([response(page, 'PATCH', /^\/v1\/mandates\/[^/]+$/), form.getByRole('button', { name: 'Save mandate' }).click()]);
  expect(patch.ok(), `patchMandate answered ${patch.status()}: ${(await patch.json().catch(() => ({})))?.message}`).toBe(true);
  await expectToast(page, mark, 'Saved to this workspace');
  await expect(dialog(page)).toBeHidden();
}

test.afterAll(async ({ playwright }) => {
  // no mandate is left paused
  const api = await apiSession(playwright);
  try {
    const { paper } = await accounts(api);
    for (const m of (await get(api, `/v1/accounts/${paper}/mandates`)).items)
      if (m.paused) await call(api, 'POST', `/v1/mandates/${m.mandate_id}/pause`, { paused: false }, idem());
  } finally {
    await api.dispose();
  }
});

test('the mandates screen lists the server mandates; an edited limit shows everywhere and survives a reload', async ({ page }, t) => {
  const { paper } = await accounts(page);
  const list = (await get(page, `/v1/accounts/${paper}/mandates`)).items as Record<string, any>[];
  note(t, 'paper mandates', list.map((m) => `${m.name} rev ${m.revision} daily_loss ${m.daily_loss} paused ${m.paused}`).join(' | '));
  expect(list.length).toBeGreaterThan(0);
  await open(page, 'mandates');
  await expect(page.locator('#main .tiles > section.card')).toHaveCount(list.length);
  for (const m of list) {
    const tl = tile(page, m.name);
    await expect(tl).toHaveCount(1);
    await expect(tl.locator('.row').filter({ hasText: 'Allocated capital' })).toContainText(usd(m.capital));
    await expect(tl.locator('.row').filter({ hasText: 'Daily loss ceiling' })).toContainText(usd(m.daily_loss));
    await expect(tl.locator('.row').filter({ hasText: 'Daily model budget' })).toContainText(usd(m.daily_model_budget));
  }

  const m = list[0]!;
  const original = m.daily_loss as string;
  // money stays a string: two fixed values, whichever differs from the current one
  const next = original === '150.00' ? '175.00' : '150.00';
  const before = await activityMark(page);
  try {
    await editDailyLoss(page, m.name, next);
    await expect(tile(page, m.name).locator('.row').filter({ hasText: 'Daily loss ceiling' })).toContainText(usd(next));
    const saved = (await get(page, `/v1/mandates/${m.mandate_id}`)) as Record<string, any>;
    note(t, 'after edit', `daily_loss ${saved.daily_loss} revision ${saved.revision} active_revision ${saved.active_revision}`);
    expect(saved.daily_loss).toBe(next);
    await reload(page, 'mandates');
    await expect(tile(page, m.name).locator('.row').filter({ hasText: 'Daily loss ceiling' })).toContainText(usd(next));
    await expect(tile(page, m.name).locator('.pill').first()).not.toHaveText('Draft');
    // v8's Desk has no mandate list: the limit shows in its strip as "Loss headroom today" (summary.daily_loss
    // headroom, B-desk §3.1), and the new-run dialog lists the mandate by name
    await nav(page, 'desk');
    const summary = await get(page, `/v1/accounts/${paper}/summary`);
    note(t, 'summary.daily_loss after the edit', JSON.stringify(summary.daily_loss));
    const headroom = page.getByRole('region', { name: 'Account at a glance' }).locator('.stat').filter({ hasText: 'Loss headroom today' });
    await expect(headroom).toContainText(summary.daily_loss?.headroom ? usd(summary.daily_loss.headroom) : '—');
    await page.getByRole('region', { name: 'Account at a glance' }).getByRole('button', { name: 'New research run' }).click();
    // exact option text: another mandate's name may contain this one's (stack.sh adds a Target 2 mandate)
    await expect(dialog(page).locator('select[name="mandate"] option').filter({ hasText: new RegExp('^' + esc(m.name) + '( · Paused)?$') })).toHaveCount(1);
    await dialog(page).getByRole('button', { name: 'Close dialog' }).click();
    await expectNewActivity(page, t, before);
  } finally {
    // put the limit back without hiding the original failure: a dialog left open would block the rail
    try {
      await closeDialog(page);
      await nav(page, 'mandates');
      if ((await get(page, `/v1/mandates/${m.mandate_id}`)).daily_loss !== original) await editDailyLoss(page, m.name, original);
    } catch (error) {
      note(t, 'clean-up failed (daily loss not restored)', (error as Error).message.split('\n')[0]!);
    }
  }
  await expect(tile(page, m.name).locator('.row').filter({ hasText: 'Daily loss ceiling' })).toContainText(usd(original));
});

test('pause one mandate and resume it from its tile', async ({ page }, t) => {
  const { paper } = await accounts(page);
  const m = (await get(page, `/v1/accounts/${paper}/mandates`)).items[0];
  await open(page, 'mandates');
  const tl = tile(page, m.name);
  await expect(tl.locator('.pill').first()).toHaveText('Active');
  let mark = await toastMark(page);
  const [res] = await Promise.all([response(page, 'POST', /^\/v1\/mandates\/[^/]+\/pause$/), tl.getByRole('button', { name: 'Pause new entries' }).click()]);
  expect(res.ok(), `setMandatePaused answered ${res.status()}`).toBe(true);
  await expectToast(page, mark, 'New entries paused. Open positions keep their protection.');
  await expect(tl.locator('.pill').first()).toHaveText('Paused');
  await reload(page, 'mandates');
  await expect(tl.locator('.pill').first()).toHaveText('Paused');
  expect((await get(page, `/v1/mandates/${m.mandate_id}`)).paused).toBe(true);
  // v8: the Desk raises the paused mandate in "Needs you" (attention item mandate_paused, B-desk §3.3)
  await nav(page, 'desk');
  await findDeskItem(page, 'A mandate is paused', `New entries are paused on “${m.name}”`);
  // the new-run dialog names the paused mandate
  await nav(page, 'room');
  await page.locator('#main .roomtop').getByRole('button', { name: 'New research run' }).click();
  await expect(dialog(page).locator('select[name="mandate"] option').filter({ hasText: new RegExp('^' + esc(m.name) + ' · Paused$') })).toHaveCount(1);
  await dialog(page).getByRole('button', { name: 'Close dialog' }).click();
  await nav(page, 'mandates');

  mark = await toastMark(page);
  await tl.getByRole('button', { name: 'Resume entries' }).click();
  await expectToast(page, mark, 'Entries resumed');
  await expect(tl.locator('.pill').first()).toHaveText('Active');
  expect((await get(page, `/v1/mandates/${m.mandate_id}`)).paused).toBe(false);
  note(t, 'mandate', m.name);
});
