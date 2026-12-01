import { expect, test, type Page } from '@playwright/test';
import { goto, open, toast } from './helpers';

const f = (page: Page, name: string) => page.locator(`#profileForm [name=${name}]`);
const state = (page: Page) => page.locator('#profileState');
const pill = (page: Page) => page.locator('#main .card .cardhead .pill').first();
const role = (page: Page, name: string) => page.locator('.rolepick', { hasText: name });
const act = (page: Page, name: 'Save draft' | 'Test fixture' | 'Publish profile') => page.getByRole('button', { name });

const ROLES: [string, string, string][] = [
  ['Coordinator', 'OpenAI', 'openai-reasoning-demo'],
  ['News analyst', 'Anthropic', 'claude-adaptive-demo'],
  ['Technical analyst', 'Ollama', 'local-research-demo'],
  ['Quant researcher', 'Google', 'gemini-thinking-demo'],
  ['Strategy selector', 'OpenAI', 'openai-reasoning-demo'],
  ['Challenger', 'OpenRouter', 'router-model-demo'],
  ['Portfolio planner', 'OpenAI', 'openai-reasoning-demo'],
  ['Position monitor', 'Ollama', 'local-research-demo'],
  ['Outcome reviewer', 'Groq', 'groq-reasoning-demo'],
];

test.beforeEach(async ({ page }) => {
  await open(page, 'studio');
  await expect(page.locator('#profileForm')).toBeVisible();
});

test('[studio] the nine roles are listed with provider and revision; choosing each shows its own form', async ({ page }) => {
  await expect(page.locator('.rolepick')).toHaveCount(9);
  await expect(page.locator('#main').getByRole('link', { name: 'Model routing' })).toHaveAttribute('href', '#models');
  await expect(page.locator('#main').getByRole('link', { name: 'Provider connections' })).toHaveAttribute('href', '#providers');
  await expect(page.locator('.rolepick[aria-current="true"]')).toContainText('News analyst'); // the reference opens on agent 1
  for (const [name, type, model] of ROLES) {
    const btn = role(page, name);
    await expect(btn).toContainText(type + ' · v1');
    await btn.click();
    await expect(btn).toHaveAttribute('aria-current', 'true');
    await expect(page.locator('.rolepick[aria-current="true"]')).toHaveCount(1);
    await expect(page.locator('#main .cardhead').filter({ hasText: name }).first()).toBeVisible();
    await expect(pill(page)).toHaveText('Published');
    await expect(f(page, 'provider').locator('option:checked')).toHaveText(type + ' fixture');
    await expect(f(page, 'model')).toHaveValue(model);
    await expect(state(page)).toHaveText('Published revision 1.');
  }
});

test('[studio] provider change swaps the model list, the reasoning control and the fallback list', async ({ page }) => {
  const reasonLabel = (text: string) => page.locator('#reasonFields label', { hasText: text });
  await role(page, 'Coordinator').click();
  await expect(reasonLabel('Reasoning effort')).toBeVisible();
  await expect(f(page, 'reason').locator('option')).toHaveText(['default', 'low', 'medium', 'high']);
  await expect(f(page, 'fallback').locator('option')).toHaveText(['No fallback', 'Anthropic fixture', 'Google fixture', 'OpenRouter fixture', 'Ollama fixture', 'Groq fixture']);
  const cases: [string, string, string, string[] | null][] = [
    ['Anthropic fixture', 'claude-adaptive-demo', 'Adaptive thinking effort', ['default', 'low', 'medium', 'high']],
    ['Google fixture', 'gemini-thinking-demo', 'Thinking budget · tokens', null],
    ['Ollama fixture', 'local-research-demo', 'Thinking mode', ['default', 'enabled', 'disabled']],
    ['OpenRouter fixture', 'router-model-demo', 'Reasoning effort', ['default', 'low', 'medium', 'high']],
    ['Groq fixture', 'groq-reasoning-demo', 'Reasoning effort', ['default', 'low', 'medium', 'high']],
  ];
  for (const [provider, model, label, values] of cases) {
    await f(page, 'provider').selectOption({ label: provider });
    await expect(f(page, 'model')).toHaveValue(model);
    await expect(reasonLabel(label)).toBeVisible();
    if (values) await expect(f(page, 'reason').locator('option')).toHaveText(values);
    else {
      await expect(f(page, 'reason')).toHaveAttribute('type', 'number');
      await expect(f(page, 'reason')).toHaveAttribute('max', '32768');
    }
    // the fallback list never offers the provider itself and resets to "No fallback"
    await expect(f(page, 'fallback')).toHaveValue('');
    await expect(f(page, 'fallback').locator('option')).toHaveCount(6);
    await expect(f(page, 'fallback').locator('option', { hasText: provider })).toHaveCount(0);
    await expect(state(page)).toHaveText('Unsaved edits. Test this configuration before publishing.');
  }
});

test('[studio] save, test, publish in order: status lines, pill, toasts, role list, persistence and the other screens', async ({ page }) => {
  await role(page, 'News analyst').click();
  await expect(state(page)).toHaveText('Published revision 1.');
  // publishing before a test is refused
  await f(page, 'prompt').fill('Check the release time and novelty. Cite sources.');
  await expect(state(page)).toHaveText('Unsaved edits. Test this configuration before publishing.');
  await act(page, 'Publish profile').click();
  await expect(toast(page)).toHaveText('Test this draft with a verified provider before publishing.');
  await expect(pill(page)).toHaveText('Published');
  // save draft
  await act(page, 'Save draft').click();
  await expect(toast(page)).toHaveText('Draft saved');
  await expect(state(page)).toHaveText('Draft saved.');
  await expect(pill(page)).toHaveText('Draft');
  await expect(role(page, 'News analyst')).toContainText('Anthropic · v1 · draft');
  // a saved but untested draft still cannot be published
  await act(page, 'Publish profile').click();
  await expect(toast(page)).toHaveText('Test this draft with a verified provider before publishing.');
  // the draft shows on Model routing as a staged change
  await goto(page, 'models');
  await expect(page.locator('.sumbar .pill', { hasText: 'staged change' })).toHaveText('1 staged change');
  await expect(page.locator('.mcard').nth(1).locator('.pill', { hasText: 'Staged' })).toBeVisible();
  await goto(page, 'studio');
  await role(page, 'News analyst').click();
  await expect(state(page)).toHaveText('Draft saved.');
  // test
  await act(page, 'Test fixture').click();
  await expect(toast(page)).toHaveText('Fixture passed · schema, route, tools and budget validated');
  await expect(state(page)).toHaveText('Fixture passed for the last tested draft.');
  // editing after the test voids it
  await f(page, 'prompt').fill('Different instructions after the test.');
  await expect(state(page)).toHaveText('Unsaved edits. Test this configuration before publishing.');
  await act(page, 'Publish profile').click();
  await expect(toast(page)).toHaveText('Test this draft with a verified provider before publishing.');
  await act(page, 'Test fixture').click();
  await expect(state(page)).toHaveText('Fixture passed for the last tested draft.');
  // survives a reload: the tested draft is stored with the profile
  await page.reload();
  await expect(page.locator('#profileForm')).toBeVisible();
  await role(page, 'News analyst').click();
  await expect(pill(page)).toHaveText('Draft');
  await expect(state(page)).toHaveText('Fixture passed for the last tested draft.');
  // publish
  await act(page, 'Publish profile').click();
  await expect(toast(page)).toHaveText('Profile published for future runs');
  await expect(pill(page)).toHaveText('Published');
  await expect(state(page)).toHaveText('Published revision 2.');
  await expect(role(page, 'News analyst')).toContainText('Anthropic · v2');
  await expect(f(page, 'prompt')).toHaveValue('Different instructions after the test.');
  await goto(page, 'models');
  await expect(page.locator('.mcard').nth(1).locator('.pill', { hasText: 'v2' })).toBeVisible();
  await goto(page, 'audit');
  await expect(page.locator('#main tbody tr', { hasText: 'News analyst · Published profile v2' })).toBeVisible();
  await expect(page.locator('#main tbody tr', { hasText: 'News analyst · Saved draft' })).toBeVisible();
  await expect(page.locator('#main tbody tr', { hasText: 'News analyst · Fixture validation passed' }).first()).toBeVisible();
});

test('[studio] a draft moved to another provider can be tested and published (model and effort apply)', async ({ page }) => {
  await role(page, 'Coordinator').click();
  await f(page, 'provider').selectOption({ label: 'Groq fixture' });
  await f(page, 'reason').selectOption('high');
  await act(page, 'Test fixture').click();
  await expect(toast(page)).toHaveText('Fixture passed · schema, route, tools and budget validated');
  await act(page, 'Publish profile').click();
  await expect(toast(page)).toHaveText('Profile published for future runs');
  await expect(role(page, 'Coordinator')).toContainText('Groq · v2');
  await expect(f(page, 'provider').locator('option:checked')).toHaveText('Groq fixture');
  await expect(f(page, 'model')).toHaveValue('groq-reasoning-demo');
  await expect(f(page, 'reason')).toHaveValue('high');
  await goto(page, 'models');
  await expect(page.locator('#m-0 option:checked')).toHaveText('groq-reasoning-demo · Fast');
  await expect(page.getByRole('group', { name: 'Reasoning effort for Coordinator' }).getByRole('button', { name: 'High' })).toHaveAttribute('aria-pressed', 'true');
});

test('[studio] validation: daily ceiling must cover one call, a tool is required, instructions are required', async ({ page }) => {
  // daily ceiling below the per-call cap
  await f(page, 'cap').fill('1.00');
  await f(page, 'day').fill('0.50');
  for (const a of ['Save draft', 'Test fixture', 'Publish profile'] as const) {
    await act(page, a).click();
    await expect(toast(page)).toHaveText('Add instructions and a tool. The daily budget must cover one call.');
    await page.evaluate(() => (document.querySelector('#toast') as HTMLElement).setAttribute('hidden', ''));
  }
  await expect(pill(page)).toHaveText('Published');
  await f(page, 'day').fill('1.00'); // equal is enough
  await act(page, 'Save draft').click();
  await expect(toast(page)).toHaveText('Draft saved');
  // no tool
  const tools = page.locator('#profileForm input[name=tools]');
  await expect(tools).toHaveCount(2);
  for (let i = 0; i < 2; i++) await tools.nth(i).uncheck();
  await act(page, 'Save draft').click();
  await expect(toast(page)).toHaveText('Add instructions and a tool. The daily budget must cover one call.');
  await tools.nth(0).check();
  // empty instructions: the browser's required check stops the submit before anything is sent
  await f(page, 'prompt').fill('');
  await act(page, 'Test fixture').click();
  await expect(f(page, 'prompt')).toHaveJSProperty('validity.valueMissing', true);
  // number bounds
  await f(page, 'prompt').fill('Something.');
  await f(page, 'timeout').fill('500');
  await act(page, 'Save draft').click();
  await expect(f(page, 'timeout')).toHaveJSProperty('validity.rangeOverflow', true);
  await f(page, 'timeout').fill('0');
  await act(page, 'Save draft').click();
  await expect(f(page, 'timeout')).toHaveJSProperty('validity.rangeUnderflow', true);
});

test('[studio] advanced harness controls fold open and carry their values into the draft', async ({ page }) => {
  const adv = page.locator('#profileForm details');
  await expect(adv).not.toHaveAttribute('open', '');
  await adv.locator('summary').click();
  await expect(adv).toHaveAttribute('open', '');
  await expect(f(page, 'rounds')).toHaveValue('2');
  await expect(f(page, 'retries')).toHaveValue('1');
  await expect(f(page, 'context')).toHaveValue('8192');
  await expect(f(page, 'memory').locator('option')).toHaveText(['Run evidence', 'Run and mandate', 'Run, mandate and approved episodes']);
  await f(page, 'rounds').fill('4');
  await f(page, 'memory').selectOption('Run evidence');
  await act(page, 'Save draft').click();
  await expect(toast(page)).toHaveText('Draft saved');
  await page.reload();
  await expect(page.locator('#profileForm')).toBeVisible();
  await page.locator('#profileForm details summary').click();
  await expect(f(page, 'rounds')).toHaveValue('4');
  await expect(f(page, 'memory')).toHaveValue('Run evidence');
});

test('[studio] an untested provider cannot be tested; the refusal names the fix', async ({ page }) => {
  await goto(page, 'providers');
  await page.getByRole('button', { name: 'Add provider' }).click();
  await page.getByLabel('Connection name').fill('Unchecked');
  await page.getByLabel('Model catalog IDs').fill('un-1, un-2');
  await page.getByRole('button', { name: 'Save connection' }).click();
  await expect(toast(page)).toHaveText('Saved to this workspace');
  await goto(page, 'studio');
  await f(page, 'provider').selectOption({ label: 'Unchecked' });
  await expect(f(page, 'model').locator('option')).toHaveText(['un-1', 'un-2']);
  await act(page, 'Test fixture').click();
  await expect(toast(page)).toHaveText('Check the selected provider and fallback first.');
  await act(page, 'Publish profile').click();
  await expect(toast(page)).toHaveText('Test this draft with a verified provider before publishing.');
});

test('[studio] keyboard: role buttons are operated with Enter and Space; the form actions are real buttons', async ({ page }) => {
  const second = role(page, 'News analyst');
  await second.focus();
  await page.keyboard.press('Enter');
  await expect(second).toHaveAttribute('aria-current', 'true');
  const third = role(page, 'Technical analyst');
  await third.focus();
  await page.keyboard.press('Space');
  await expect(third).toHaveAttribute('aria-current', 'true');
  await f(page, 'prompt').focus();
  await page.keyboard.type(' extra');
  await act(page, 'Save draft').focus();
  await page.keyboard.press('Enter');
  await expect(toast(page)).toHaveText('Draft saved');
  await expect(state(page)).toHaveText('Draft saved.');
});

test('[studio] phone width: the role list stacks above the form and the form is usable', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 800 });
  await page.reload();
  await expect(page.locator('#profileForm')).toBeVisible();
  const y = await page.evaluate(() => ({
    list: document.querySelector('.rolepick')!.getBoundingClientRect().y,
    form: document.querySelector('#profileForm')!.getBoundingClientRect().y,
  }));
  expect(y.form).toBeGreaterThan(y.list);
  await act(page, 'Save draft').click();
  await expect(toast(page)).toHaveText('Draft saved');
});
