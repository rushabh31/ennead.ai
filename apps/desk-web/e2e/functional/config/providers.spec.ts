import { expect, test, type Page } from '@playwright/test';
import { goto, open, toast } from './helpers';

const tile = (page: Page, name: string) => page.locator('.tiles section', { hasText: name });
const d = (page: Page) => page.locator('#dialog');
const form = (page: Page) => page.locator('#providerForm');
const fld = (page: Page, name: string) => page.locator(`#providerForm [name=${name}]`);
const row = (t: ReturnType<typeof tile>, label: string) => t.locator('.row', { hasText: label });

async function add(page: Page, v: { name: string; type?: string; endpoint?: string; method?: string; models?: string; key?: string; ref?: string }) {
  await page.getByRole('button', { name: 'Add provider' }).click();
  await expect(page.locator('#dialogTitle')).toHaveText('Add provider connection');
  await fld(page, 'name').fill(v.name);
  if (v.type) await fld(page, 'type').selectOption(v.type);
  if (v.endpoint !== undefined) await fld(page, 'endpoint').fill(v.endpoint);
  if (v.method) await fld(page, 'method').selectOption(v.method);
  if (v.models !== undefined) await fld(page, 'models').fill(v.models);
  if (v.key !== undefined) await fld(page, 'key').fill(v.key);
  if (v.ref !== undefined) await fld(page, 'ref').fill(v.ref);
}
const save = (page: Page) => d(page).getByRole('button', { name: 'Save connection' }).click();

test.beforeEach(async ({ page }) => {
  await open(page, 'providers');
  await expect(page.locator('.tiles section')).toHaveCount(6);
});

test('[providers] the six seeded connections show type, endpoint, catalog size, roles and credential', async ({ page }) => {
  await expect(page.locator('.tiles section h2')).toHaveText(['OpenAI fixture', 'Anthropic fixture', 'Google fixture', 'OpenRouter fixture', 'Ollama fixture', 'Groq fixture']);
  const openai = tile(page, 'OpenAI fixture');
  await expect(openai).toContainText('OpenAI · https://api.openai.com/v1');
  await expect(openai.locator('.pill')).toHaveText('Fixture verified');
  await expect(row(openai, 'Model catalog')).toContainText('2 models');
  await expect(row(openai, 'Assigned roles')).toContainText('3');
  await expect(row(openai, 'Credential')).toContainText('Built-in fixture');
  await expect(row(tile(page, 'OpenRouter fixture'), 'Model catalog')).toContainText('1 model');
  await expect(row(tile(page, 'Ollama fixture'), 'Assigned roles')).toContainText('2');
  await expect(page.locator('.notice, .attn-item').filter({ hasText: 'Connections are stored by the local desk.' }).first()).toBeVisible();
});

test('[providers] Check fixture on a seeded connection passes and writes to the activity log', async ({ page }) => {
  await tile(page, 'Groq fixture').getByRole('button', { name: 'Check fixture' }).click();
  await expect(toast(page)).toHaveText('Fixture configuration check passed');
  await goto(page, 'audit');
  await expect(page.locator('#main tbody tr', { hasText: 'Groq fixture · Passed offline configuration check' }).first()).toBeVisible();
  await expect(page.locator('#main tbody tr', { hasText: 'Groq fixture · Passed offline configuration check' }).first().locator('.pill')).toHaveText('Provider');
});

test('[providers] add with the fixture method: saved untested, then verified by Check fixture; survives a reload', async ({ page }) => {
  await add(page, { name: 'Research OpenAI', models: 'ro-1, ro-2', method: 'fixture' });
  await expect(d(page).locator('#credField')).toBeEmpty();
  await save(page);
  await expect(toast(page)).toHaveText('Saved to this workspace');
  await expect(d(page)).toBeHidden();
  const t = tile(page, 'Research OpenAI');
  await expect(t).toBeVisible();
  await expect(t.locator('.pill')).toHaveText('Untested');
  await expect(row(t, 'Credential')).toContainText('Built-in fixture');
  await expect(row(t, 'Model catalog')).toContainText('2 models');
  await expect(row(t, 'Assigned roles')).toContainText('0');
  await t.getByRole('button', { name: 'Check fixture' }).click();
  await expect(toast(page)).toHaveText('Fixture configuration check passed');
  await expect(t.locator('.pill')).toHaveText('Fixture verified');
  await page.reload();
  await expect(tile(page, 'Research OpenAI').locator('.pill')).toHaveText('Fixture verified');
  await goto(page, 'audit');
  await expect(page.locator('#main tbody tr', { hasText: 'Research OpenAI · Connection saved' }).first()).toBeVisible();
});

test('[providers] session key: required, held server side, never rendered back or kept in web storage', async ({ page }) => {
  const SECRET = 'sk-demo-SECRET-12345';
  await add(page, { name: 'Session provider', method: 'session', models: 'sess-1' });
  await expect(d(page).getByText('Held in server memory until restart. Enter a test value only.')).toBeVisible();
  await expect(fld(page, 'key')).toHaveAttribute('type', 'password');
  await expect(fld(page, 'key')).toHaveAttribute('autocomplete', 'off');
  await expect(fld(page, 'key')).toHaveAttribute('required', '');
  await save(page);
  await expect(fld(page, 'key')).toHaveJSProperty('validity.valueMissing', true);
  await expect(d(page)).toBeVisible();
  await fld(page, 'key').fill(SECRET);
  await save(page);
  await expect(toast(page)).toHaveText('Saved to this workspace');
  const t = tile(page, 'Session provider');
  await expect(row(t, 'Credential')).toContainText('Session key loaded');
  // never rendered back
  await expect(page.locator('body')).not.toContainText(SECRET);
  await t.getByRole('button', { name: 'Edit connection' }).click();
  await expect(page.locator('#dialogTitle')).toHaveText('Edit provider connection');
  await expect(fld(page, 'method')).toHaveValue('session');
  await expect(fld(page, 'key')).toHaveValue('');
  await expect(fld(page, 'key')).not.toHaveAttribute('required', '');
  expect(await page.evaluate(() => document.documentElement.outerHTML.includes('SECRET-12345'))).toBe(false);
  // not in web storage, before or after a reload
  const inStorage = () =>
    page.evaluate((s) => JSON.stringify({ ...localStorage }).includes(s) || JSON.stringify({ ...sessionStorage }).includes(s), SECRET);
  expect(await inStorage()).toBe(false);
  await page.keyboard.press('Escape');
  await page.reload();
  expect(await inStorage()).toBe(false);
  // an edit without a new key keeps the key loaded
  await tile(page, 'Session provider').getByRole('button', { name: 'Edit connection' }).click();
  await d(page).getByRole('button', { name: 'Save connection' }).click();
  await expect(toast(page)).toHaveText('Saved to this workspace');
  await expect(row(tile(page, 'Session provider'), 'Credential')).toContainText('Session key loaded');
  // a session provider with its key can be checked
  await tile(page, 'Session provider').getByRole('button', { name: 'Check fixture' }).click();
  await expect(toast(page)).toHaveText('Fixture configuration check passed');
});

test('[providers] vault reference: pattern vault:.+ and the saved credential label', async ({ page }) => {
  await add(page, { name: 'Vault provider', method: 'vault', models: 'v-1' });
  await expect(d(page).getByText('Secret reference')).toBeVisible();
  await expect(fld(page, 'ref')).toHaveValue('vault:workspace/');
  await fld(page, 'ref').fill('plain-secret');
  await save(page);
  await expect(fld(page, 'ref')).toHaveJSProperty('validity.patternMismatch', true);
  await expect(d(page)).toBeVisible();
  await fld(page, 'ref').fill('vault:workspace/openai-research');
  await save(page);
  await expect(toast(page)).toHaveText('Saved to this workspace');
  await expect(row(tile(page, 'Vault provider'), 'Credential')).toContainText('Vault reference');
  await expect(page.locator('body')).not.toContainText('plain-secret');
});

test('[providers] method none: allowed for Custom and Ollama, refused for the others', async ({ page }) => {
  await add(page, { name: 'No auth OpenAI', method: 'none', models: 'n-1' });
  await save(page);
  await expect(toast(page)).toHaveText('Choose fixture, session or vault credentials for this provider.');
  await expect(d(page)).toBeVisible();
  await fld(page, 'type').selectOption('Ollama');
  await expect(fld(page, 'endpoint')).toHaveValue('http://localhost:11434');
  await expect(fld(page, 'models')).toHaveValue('local-research-demo');
  await save(page);
  await expect(toast(page)).toHaveText('Saved to this workspace');
  await expect(row(tile(page, 'No auth OpenAI'), 'Credential')).toContainText('None');
  await add(page, { name: 'Custom none', type: 'Custom', method: 'none', models: 'c-1' });
  await expect(fld(page, 'endpoint')).toHaveValue('https://example.invalid/v1');
  await save(page);
  await expect(row(tile(page, 'Custom none'), 'Credential')).toContainText('None');
});

test('[providers] changing the provider type fills the endpoint and first model of that type', async ({ page }) => {
  await page.getByRole('button', { name: 'Add provider' }).click();
  await expect(fld(page, 'type').locator('option')).toHaveText(['OpenAI', 'Anthropic', 'Google', 'OpenRouter', 'Ollama', 'Groq', 'Custom']);
  await expect(fld(page, 'endpoint')).toHaveValue('https://api.openai.com/v1');
  const expected: Record<string, [string, string]> = {
    Anthropic: ['https://api.anthropic.com', 'claude-adaptive-demo'],
    Google: ['https://generativelanguage.googleapis.com', 'gemini-thinking-demo'],
    OpenRouter: ['https://openrouter.ai/api/v1', 'router-model-demo'],
    Groq: ['https://api.groq.com/openai/v1', 'groq-reasoning-demo'],
  };
  for (const [type, [url, model]] of Object.entries(expected)) {
    await fld(page, 'type').selectOption(type);
    await expect(fld(page, 'endpoint')).toHaveValue(url);
    await expect(fld(page, 'models')).toHaveValue(model);
  }
});

test('[providers] validation refusals: bad URL, embedded credentials, query, missing models, blank name', async ({ page }) => {
  await add(page, { name: 'Bad URL', models: 'm-1', endpoint: 'not a url' });
  await save(page);
  await expect(fld(page, 'endpoint')).toHaveJSProperty('validity.typeMismatch', true);
  await expect(d(page)).toBeVisible();
  const NOTICE = 'Use an HTTP(S) base URL without embedded credentials or query parameters.';
  for (const url of ['https://user:pw@api.example.com/v1', 'ftp://api.example.com/v1', 'https://api.example.com/v1?key=1', 'https://api.example.com/v1#frag']) {
    await fld(page, 'endpoint').fill(url);
    await save(page);
    await expect(toast(page), url).toHaveText(NOTICE);
    await expect(d(page)).toBeVisible();
    await page.evaluate(() => document.querySelector('#toast')!.setAttribute('hidden', ''));
  }
  await fld(page, 'endpoint').fill('https://api.example.com/v1');
  // an empty models field is stopped by the browser; commas and spaces only reach the app check
  await fld(page, 'models').fill('');
  await save(page);
  await expect(fld(page, 'models')).toHaveJSProperty('validity.valueMissing', true);
  await fld(page, 'models').fill(' , ,');
  await save(page);
  await expect(toast(page)).toHaveText('Enter a name and at least one model identifier.');
  await fld(page, 'models').fill('m-1');
  await fld(page, 'name').fill('   ');
  await page.evaluate(() => document.querySelector('#toast')!.setAttribute('hidden', ''));
  await save(page);
  await expect(toast(page)).toHaveText('Enter a name and at least one model identifier.');
  await expect(page.locator('.tiles section')).toHaveCount(6);
});

test('[providers] edit: prefilled, saved, and a model used by a published profile cannot be removed', async ({ page }) => {
  await tile(page, 'OpenAI fixture').getByRole('button', { name: 'Edit connection' }).click();
  await expect(page.locator('#dialogTitle')).toHaveText('Edit provider connection');
  await expect(fld(page, 'name')).toHaveValue('OpenAI fixture');
  await expect(fld(page, 'type')).toHaveValue('OpenAI');
  await expect(fld(page, 'endpoint')).toHaveValue('https://api.openai.com/v1');
  await expect(fld(page, 'method')).toHaveValue('fixture');
  await expect(fld(page, 'models')).toHaveValue('openai-reasoning-demo, openai-fast-demo');
  // openai-reasoning-demo runs three published agents
  await fld(page, 'models').fill('openai-fast-demo');
  await save(page);
  await expect(toast(page)).toHaveText('Keep models that published agent profiles use.');
  await expect(d(page)).toBeVisible();
  await fld(page, 'models').fill('openai-reasoning-demo, openai-fast-demo, openai-extra-demo');
  await fld(page, 'name').fill('OpenAI team');
  await save(page);
  await expect(toast(page)).toHaveText('Saved to this workspace');
  await expect(d(page)).toBeHidden();
  const t = tile(page, 'OpenAI team');
  await expect(row(t, 'Model catalog')).toContainText('3 models');
  await expect(row(t, 'Assigned roles')).toContainText('3');
  await expect(tile(page, 'OpenAI fixture')).toHaveCount(0);
  // the renamed connection shows on Agent Studio and Model routing
  await goto(page, 'studio');
  await expect(page.locator('#profileForm [name=provider] option', { hasText: 'OpenAI team' })).toHaveCount(1);
  await goto(page, 'models');
  await expect(page.locator('#m-0 optgroup').first()).toHaveAttribute('label', /^OpenAI team/);
});

test('[providers] the dialog closes with Escape and focus returns to the button that opened it', async ({ page }) => {
  const add = page.getByRole('button', { name: 'Add provider' });
  await add.focus();
  await page.keyboard.press('Enter');
  await expect(d(page)).toBeVisible();
  await expect(fld(page, 'name')).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(d(page)).toBeHidden();
  await expect(add).toBeFocused();
  const edit = tile(page, 'Groq fixture').getByRole('button', { name: 'Edit connection' });
  await edit.click();
  await d(page).getByRole('button', { name: 'Close dialog' }).click();
  await expect(d(page)).toBeHidden();
  await expect(edit).toBeFocused();
});

test('[providers] phone width: tiles stack and the form can be saved', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 800 });
  await page.reload();
  await expect(page.locator('.tiles section')).toHaveCount(6);
  await add(page, { name: 'Phone provider', models: 'p-1' });
  await save(page);
  await expect(toast(page)).toHaveText('Saved to this workspace');
  await expect(tile(page, 'Phone provider')).toBeVisible();
});
