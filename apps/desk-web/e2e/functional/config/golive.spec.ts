import { expect, test } from '@playwright/test';
import { closePaperTrade, dialog, goto, open, setEnv, toast, envSwitch, saveLiveSteps } from './helpers';

const step = (page: import('@playwright/test').Page, title: string) => page.locator('.step', { has: page.getByRole('heading', { name: title }) });

test('[golive] fresh state: step 1 current, 2-5 locked, no Switch to Live', async ({ page }) => {
  await open(page, 'golive');
  await expect(step(page, 'Connect a broker')).toHaveClass(/cur/);
  for (const t of ['Prove it on paper', 'Set live limits', 'Choose authority', 'Unlock']) {
    await expect(step(page, t)).not.toHaveClass(/cur/);
    await expect(step(page, t).getByText('Locked', { exact: true })).toBeVisible();
  }
  await expect(page.getByRole('button', { name: 'Switch to Live' })).toHaveCount(0);
  await expect(page.locator('.step .n')).toHaveText(['1', '2', '3', '4', '5']);
});

test('[golive] step 1 validation: alias required and vault reference pattern', async ({ page }) => {
  await open(page, 'golive');
  const form = page.locator('#liveBrokerForm');
  await form.getByRole('button', { name: 'Save connection' }).click();
  await expect(page.getByLabel('Account alias')).toHaveJSProperty('validity.valueMissing', true);
  await page.getByLabel('Account alias').fill('Main live account');
  await page.getByLabel('Credential reference').fill('secret-key');
  await form.getByRole('button', { name: 'Save connection' }).click();
  await expect(page.getByLabel('Credential reference')).toHaveJSProperty('validity.patternMismatch', true);
  await expect(step(page, 'Connect a broker')).not.toHaveClass(/done/);
  await page.getByLabel('Credential reference').fill('vault:broker/alpaca-live');
  await form.getByRole('button', { name: 'Save connection' }).click();
  await expect(toast(page)).toHaveText('Saved');
  await expect(step(page, 'Connect a broker')).toHaveClass(/done/);
  await expect(step(page, 'Connect a broker')).toContainText('Alpaca · Main live account · vault:broker/alpaca-live');
});

test('[golive] paper proof needs a closed paper trade; then limits, authority, GO LIVE in order', async ({ page }) => {
  test.setTimeout(120_000);
  await open(page, 'golive');
  await saveLiveSteps(page);
  await expect(step(page, 'Prove it on paper')).toHaveClass(/cur/);
  await expect(step(page, 'Prove it on paper')).toContainText('Close at least one paper trade and reconcile its receipt first. None yet.');
  await expect(step(page, 'Prove it on paper')).toContainText('Switch to Paper, approve the KITE proposal in the Agent Room and let it close.');
  await closePaperTrade(page);
  await goto(page, 'golive');
  await expect(step(page, 'Prove it on paper')).toHaveClass(/done/);
  await expect(step(page, 'Prove it on paper')).toContainText(/1 closed paper trade reconciled · net \+?\$/);
  await expect(step(page, 'Prove it on paper').getByText('Done', { exact: true })).toBeVisible();
  await expect(step(page, 'Set live limits')).toHaveClass(/cur/);

  // limits: planned loss above gap limit is refused by the server with its message
  await page.getByLabel('Planned loss per trade · USD').fill('9000');
  await page.getByRole('button', { name: 'Save live limits' }).click();
  await expect(toast(page)).toHaveText('Planned loss must fit the gap and daily limits, and the gap limit must fit the allocation.');
  await expect(step(page, 'Set live limits')).not.toHaveClass(/done/);
  await page.getByLabel('Planned loss per trade · USD').fill('25');
  await page.getByRole('button', { name: 'Save live limits' }).click();
  await expect(toast(page)).toHaveText('Saved');
  await expect(step(page, 'Set live limits')).toHaveClass(/done/);
  await expect(step(page, 'Set live limits')).toContainText('allocation');
  await expect(step(page, 'Choose authority')).toHaveClass(/cur/);

  await page.getByLabel('What the crew may do').selectOption('Review every proposal');
  await page.getByLabel('Authority expires').selectOption('In 7 days');
  await page.getByRole('button', { name: 'Save authority' }).click();
  await expect(step(page, 'Choose authority')).toContainText('Review every proposal · expires in 7 days');
  await expect(step(page, 'Unlock')).toHaveClass(/cur/);

  // GO LIVE: wrong text keeps the button disabled
  const text = page.getByLabel('Type GO LIVE to unlock the live book');
  const unlock = page.getByRole('button', { name: 'Unlock live trading' });
  await expect(unlock).toBeDisabled();
  await text.fill('go liv');
  await expect(unlock).toBeDisabled();
  await text.fill('GO LIVE');
  await expect(unlock).toBeEnabled();
  await unlock.click();
  await expect(toast(page)).toHaveText('Live trading unlocked. Use the Paper / Live switch at the top.');
  await expect(step(page, 'Unlock')).toContainText('Live trading is unlocked. Revoke any time from Safety controls.');
  await expect(page.locator('.step.done')).toHaveCount(5);

  // Switch to Live (header action)
  await page.getByRole('button', { name: 'Switch to Live' }).click();
  await expect(envSwitch(page, 'Live')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByRole('button', { name: 'Switch to Live' })).toHaveCount(0);
  await expect(page.locator('.livestrip')).toBeVisible();
  // no locked banner once armed
  await goto(page, 'desk');
  await expect(page.getByText('Live trading is locked', { exact: true })).toHaveCount(0);

  // editing a completed step opens its form and saving it re-locks live trading (changed())
  await goto(page, 'golive');
  await expect(page.getByRole('button', { name: 'Edit' })).toHaveCount(3);
  await step(page, 'Set live limits').getByRole('button', { name: 'Edit' }).click();
  await expect(step(page, 'Set live limits')).toHaveClass(/cur/);
  await page.getByLabel('Live allocation · USD').fill('3000');
  await page.getByRole('button', { name: 'Save live limits' }).click();
  await expect(toast(page)).toHaveText('Saved');
  await expect(step(page, 'Set live limits')).toContainText('$3,000.00 allocation');
  // the edit re-locks the live book: the unlock step is current again and Switch to Live is gone
  await expect(step(page, 'Unlock')).toHaveClass(/cur/);
  await expect(step(page, 'Unlock')).not.toHaveClass(/done/);
  await expect(page.getByRole('button', { name: 'Switch to Live' })).toHaveCount(0);
  await page.getByLabel('Type GO LIVE to unlock the live book').fill('GO LIVE');
  await page.getByRole('button', { name: 'Unlock live trading' }).click();
  await expect(step(page, 'Unlock')).toHaveClass(/done/);
  await setEnv(page, 'Live');
  await goto(page, 'guard');
  await page.getByRole('button', { name: 'Revoke and lock' }).click();
  await expect(toast(page)).toHaveText('Live authority revoked. The live book is locked.');
  await expect(page.getByRole('button', { name: 'Revoke and lock' })).toBeDisabled();
  // the live book on screen locks again at once
  await expect.soft(page.getByText('Live trading is locked', { exact: true })).toBeVisible();
  await goto(page, 'golive');
  await expect(step(page, 'Unlock')).toHaveClass(/cur/);
  await expect(page.getByRole('button', { name: 'Switch to Live' })).toHaveCount(0);
  await expect(page.locator('.notice, .attn-item').filter({ hasText: 'Live trading was revoked. Unlock again to trade live.' }).first()).toBeVisible();
  // after a reload the locked banner is there (server state), proving the revoke itself held
  await page.reload();
  await setEnv(page, 'Live');
  await goto(page, 'desk');
  await expect(page.getByText('Live trading is locked', { exact: true })).toBeVisible();
});

test('[golive] Robinhood MCP is refused at the unlock with the server reason; limits and authority forms validate', async ({ page }) => {
  test.setTimeout(120_000);
  await open(page, 'golive');
  await page.locator('#liveBrokerForm select[name=broker]').selectOption('Robinhood MCP');
  await page.getByLabel('Account alias').fill('RH live');
  await page.getByLabel('Credential reference').fill('vault:broker/rh');
  await page.getByRole('button', { name: 'Save connection' }).click();
  await expect(step(page, 'Connect a broker')).toContainText('Robinhood MCP · RH live · vault:broker/rh');
  await closePaperTrade(page);
  await goto(page, 'golive');
  // limits: HTML validation (min) stops an empty or zero amount before anything is sent
  const alloc = page.getByLabel('Live allocation · USD');
  await alloc.fill('');
  await page.getByRole('button', { name: 'Save live limits' }).click();
  await expect(alloc).toHaveJSProperty('validity.valueMissing', true);
  await alloc.fill('0');
  await page.getByRole('button', { name: 'Save live limits' }).click();
  await expect(alloc).toHaveJSProperty('validity.rangeUnderflow', true);
  await expect(step(page, 'Set live limits')).not.toHaveClass(/done/);
  // gap limit above the allocation is refused by the server
  await alloc.fill('100');
  await page.getByLabel('Gap stress limit · USD').fill('500');
  await page.getByRole('button', { name: 'Save live limits' }).click();
  await expect(toast(page)).toHaveText('Planned loss must fit the gap and daily limits, and the gap limit must fit the allocation.');
  await alloc.fill('2050');
  await page.getByLabel('Gap stress limit · USD').fill('55');
  await page.getByRole('button', { name: 'Save live limits' }).click();
  await expect(toast(page)).toHaveText('Saved');
  await page.getByRole('button', { name: 'Save authority' }).click();
  await expect(step(page, 'Choose authority')).toContainText('Review every proposal · expires at the end of this session');
  // deviation golive-exact-phrase (R-H 8): only the exact phrase enables the button. The reference's liveInput (line
  // 1519) upper-cases and trims, so "go live" would arm there; the app sends what was typed and the server compares it.
  await page.getByLabel('Type GO LIVE to unlock the live book').fill('go live');
  await expect(page.getByRole('button', { name: 'Unlock live trading' })).toBeDisabled();
  // the exact phrase is accepted but the server refuses Robinhood live
  await page.getByLabel('Type GO LIVE to unlock the live book').fill('GO LIVE');
  await page.getByRole('button', { name: 'Unlock live trading' }).click();
  await expect(toast(page)).toHaveText('Robinhood live is not supported.');
  await expect(step(page, 'Unlock')).not.toHaveClass(/done/);
  await expect(page.getByRole('button', { name: 'Switch to Live' })).toHaveCount(0);
  // switching the connection to Alpaca (edit step 1) lets the unlock through
  await step(page, 'Connect a broker').getByRole('button', { name: 'Edit' }).click();
  await page.locator('#liveBrokerForm select[name=broker]').selectOption('Alpaca');
  await page.getByRole('button', { name: 'Save connection' }).click();
  await expect(step(page, 'Connect a broker')).toContainText('Alpaca · RH live');
  await page.getByLabel('Type GO LIVE to unlock the live book').fill('GO LIVE');
  await page.getByRole('button', { name: 'Unlock live trading' }).click();
  await expect(step(page, 'Unlock')).toHaveClass(/done/);
});
