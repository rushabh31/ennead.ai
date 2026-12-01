import { expect, test, type Page } from '@playwright/test';
import { goto, hash, open, toast } from './helpers';

const tile = (page: Page, name: string) => page.locator('.tiles section', { hasText: name }).filter({ has: page.getByRole('heading', { name, exact: true }) });
const d = (page: Page) => page.locator('#dialog');
const f = (page: Page, name: string) => page.locator(`#brokerForm [name=${name}]`);
const status = (t: ReturnType<typeof tile>) => t.locator('.row', { hasText: 'Status' });

test.beforeEach(async ({ page }) => {
  await open(page, 'brokers');
  await expect(page.locator('.tiles section')).toHaveCount(3);
});

test('[brokers] three tiles: simulator, Alpaca and Robinhood MCP with their status and execution', async ({ page }) => {
  await expect(page.locator('.tiles section h2')).toHaveText(['Local simulator', 'Alpaca', 'Robinhood MCP']);
  await expect(tile(page, 'Local simulator')).toContainText('Seeded offline execution');
  await expect(status(tile(page, 'Local simulator')).locator('.pill')).toHaveText('Paper engine');
  await expect(tile(page, 'Local simulator').locator('.row', { hasText: 'Execution' })).toContainText('Simulated');
  await expect(tile(page, 'Alpaca')).toContainText('Paper and live API setup');
  await expect(status(tile(page, 'Alpaca'))).toContainText('Setup available');
  await expect(tile(page, 'Alpaca').locator('.row', { hasText: 'Execution' })).toContainText('Design preview');
  await expect(tile(page, 'Robinhood MCP')).toContainText('Dedicated external-agent account');
  await expect(tile(page, 'Local simulator').getByRole('button')).toHaveText('Inspect simulator');
  await expect(tile(page, 'Alpaca').getByRole('button')).toHaveText('Configure integration');
  await expect(tile(page, 'Robinhood MCP').getByRole('button')).toHaveText('Configure integration');
});

test('[brokers] the simulator dialog explains the paper engine and links to positions', async ({ page }) => {
  const btn = tile(page, 'Local simulator').getByRole('button', { name: 'Inspect simulator' });
  await btn.click();
  await expect(page.locator('#dialogTitle')).toHaveText('Local simulator');
  await expect(d(page).locator('.pill')).toHaveText('Paper engine');
  await expect(d(page)).toContainText('Executes the seeded KITE scenario on the desk paper simulator. Partial fills, duplicate-fill suppression and trade economics come from a fixed replay.');
  await page.keyboard.press('Escape');
  await expect(d(page)).toBeHidden();
  await expect(btn).toBeFocused();
  await btn.click();
  await d(page).getByRole('link', { name: 'View positions' }).click();
  await expect.poll(() => hash(page)).toBe('#orders');
  await expect(d(page)).toBeHidden();
});

test('[brokers] Alpaca draft: the environment switch changes the endpoint, validation, save, tile status, reopen', async ({ page }) => {
  await tile(page, 'Alpaca').getByRole('button', { name: 'Configure integration' }).click();
  await expect(page.locator('#dialogTitle')).toHaveText('Alpaca integration');
  await expect(d(page)).toContainText('Save a setup draft. Broker credentials are read by the account worker only. Live routing stays locked until live access is unlocked.');
  await expect(f(page, 'environment').locator('option')).toHaveText(['Paper', 'Live']);
  await expect(f(page, 'endpoint')).toHaveValue('https://paper-api.alpaca.markets');
  await expect(f(page, 'ref')).toHaveValue('vault:broker/');
  await expect(d(page).getByText('Broker credential reference')).toBeVisible();
  await f(page, 'environment').selectOption('Live');
  await expect(f(page, 'endpoint')).toHaveValue('https://api.alpaca.markets');
  await f(page, 'environment').selectOption('Paper');
  await expect(f(page, 'endpoint')).toHaveValue('https://paper-api.alpaca.markets');
  // validation: alias required, reference pattern, URL type
  const submit = d(page).getByRole('button', { name: 'Save integration draft' });
  await submit.click();
  await expect(f(page, 'alias')).toHaveJSProperty('validity.valueMissing', true);
  await f(page, 'alias').fill('Paper desk');
  await f(page, 'ref').fill('no-vault');
  await submit.click();
  await expect(f(page, 'ref')).toHaveJSProperty('validity.patternMismatch', true);
  await f(page, 'ref').fill('vault:broker/alpaca-paper');
  await f(page, 'endpoint').fill('not a url');
  await submit.click();
  await expect(f(page, 'endpoint')).toHaveJSProperty('validity.typeMismatch', true);
  await expect(d(page)).toBeVisible();
  await f(page, 'endpoint').fill('https://paper-api.alpaca.markets');
  await submit.click();
  await expect(toast(page)).toHaveText('Saved to this workspace');
  await expect(d(page)).toBeHidden();
  await expect(status(tile(page, 'Alpaca')).locator('.pill')).toHaveText('Draft configured');
  // the other tiles are untouched
  await expect(status(tile(page, 'Robinhood MCP'))).toContainText('Setup available');
  // reopen: the draft values are back; survives a reload
  await page.reload();
  await expect(status(tile(page, 'Alpaca')).locator('.pill')).toHaveText('Draft configured');
  await tile(page, 'Alpaca').getByRole('button', { name: 'Configure integration' }).click();
  await expect(f(page, 'alias')).toHaveValue('Paper desk');
  await expect(f(page, 'ref')).toHaveValue('vault:broker/alpaca-paper');
  await expect(f(page, 'environment')).toHaveValue('Paper');
  await expect(f(page, 'endpoint')).toHaveValue('https://paper-api.alpaca.markets');
  await page.keyboard.press('Escape');
  await goto(page, 'audit');
  await expect(page.locator('#main tbody tr', { hasText: 'Alpaca · Setup draft saved' }).first().locator('.pill')).toHaveText('Broker');
});

test('[brokers] Alpaca Live draft keeps the live endpoint and does not unlock anything', async ({ page }) => {
  await tile(page, 'Alpaca').getByRole('button', { name: 'Configure integration' }).click();
  await f(page, 'environment').selectOption('Live');
  await f(page, 'alias').fill('Live draft');
  await f(page, 'ref').fill('vault:broker/alpaca-live');
  await d(page).getByRole('button', { name: 'Save integration draft' }).click();
  await expect(toast(page)).toHaveText('Saved to this workspace');
  await tile(page, 'Alpaca').getByRole('button', { name: 'Configure integration' }).click();
  await expect(f(page, 'environment')).toHaveValue('Live');
  await expect(f(page, 'endpoint')).toHaveValue('https://api.alpaca.markets');
  await page.keyboard.press('Escape');
  // a draft is not live access: the live book is still locked and step 1 of Live access is still open
  await goto(page, 'golive');
  await expect(page.locator('.step.done')).toHaveCount(0);
  await page.getByRole('group', { name: 'Environment' }).getByRole('button', { name: 'Live' }).click();
  await goto(page, 'desk');
  await expect(page.locator('#main .attn-item', { hasText: 'Live trading is locked' })).toBeVisible();
});

test('[brokers] Robinhood MCP draft: live only, its own reference label and default endpoint', async ({ page }) => {
  await tile(page, 'Robinhood MCP').getByRole('button', { name: 'Configure integration' }).click();
  await expect(page.locator('#dialogTitle')).toHaveText('Robinhood MCP integration');
  await expect(f(page, 'environment').locator('option')).toHaveText(['Live']);
  await expect(d(page).getByText('MCP authorization reference')).toBeVisible();
  await expect(f(page, 'endpoint')).toHaveValue('https://agent.robinhood.com/mcp/trading');
  await f(page, 'alias').fill('RH account');
  await f(page, 'ref').fill('vault:broker/rh-mcp');
  await d(page).getByRole('button', { name: 'Save integration draft' }).click();
  await expect(toast(page)).toHaveText('Saved to this workspace');
  await expect(status(tile(page, 'Robinhood MCP')).locator('.pill')).toHaveText('Draft configured');
  await expect(status(tile(page, 'Alpaca'))).toContainText('Setup available');
});

test('[brokers] phone width: the tiles stack and a dialog fits the screen', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 800 });
  await page.reload();
  await expect(page.locator('.tiles section')).toHaveCount(3);
  await tile(page, 'Alpaca').getByRole('button', { name: 'Configure integration' }).click();
  const box = await d(page).boundingBox();
  expect(box!.width).toBeLessThanOrEqual(390);
  await expect(d(page).getByRole('button', { name: 'Save integration draft' })).toBeVisible();
});
