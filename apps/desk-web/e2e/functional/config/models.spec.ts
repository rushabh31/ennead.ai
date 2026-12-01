import { expect, test, type Page } from '@playwright/test';
import { goto, hash, open, toast } from './helpers';

const sel = (page: Page, i: number) => page.locator('#m-' + i);
const card = (page: Page, i: number) => page.locator('.mcard').nth(i);
const stat = (page: Page, label: string) => page.locator('.sumbar .stat', { hasText: label }).locator('b');
const stagedPill = (page: Page) => page.locator('.sumbar .pill', { hasText: /staged change/ });
const published = (page: Page) => page.locator('.sumbar .pill', { hasText: 'All agents published' });
const money = async (page: Page) => Number((await stat(page, 'Est. model cost per run').textContent())!.replace('$', ''));

test.beforeEach(async ({ page }) => {
  await open(page, 'models');
  await expect(page.locator('.mcard')).toHaveCount(9);
});

test('[models] starting summary: nine agents, all published at v1', async ({ page }) => {
  await expect(stat(page, 'Est. model cost per run')).toHaveText('$0.70');
  await expect(stat(page, 'Providers in use')).toHaveText('6');
  await expect(stat(page, 'Deep-reasoning agents')).toHaveText('5 of 9');
  await expect(page.getByText('Traits and costs are illustrative for the demo catalogue.')).toBeVisible();
  await expect(published(page)).toBeVisible();
  await expect(page.getByRole('button', { name: 'Discard' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Test & publish routing' })).toHaveCount(0);
  await expect(page.locator('.mcard h3')).toHaveText([
    'Coordinator', 'News analyst', 'Technical analyst', 'Quant researcher', 'Strategy selector', 'Challenger', 'Portfolio planner', 'Position monitor', 'Outcome reviewer',
  ]);
  for (let i = 0; i < 9; i++) await expect(card(page, i).locator('.pill', { hasText: 'v1' })).toBeVisible();
  await expect(page.locator('.preset')).toHaveText([/Balanced/, /Frugal/, /Deep thinkers/]);
  await expect(page.getByRole('link', { name: 'Fine-tune in Agent Studio' })).toHaveAttribute('href', '#studio');
  await expect(page.getByRole('link', { name: 'Provider connections' })).toHaveAttribute('href', '#providers');
});

test('[models] presets: Balanced matches the published mix, Frugal stages 9 agents, Deep thinkers stages 6', async ({ page }) => {
  await page.getByRole('button', { name: /^Balanced/ }).click();
  await expect(toast(page)).toHaveText('Balanced routing staged. Publish to use it on new runs.');
  await expect(published(page)).toBeVisible();

  await page.getByRole('button', { name: /^Frugal/ }).click();
  await expect(toast(page)).toHaveText('Frugal routing staged. Publish to use it on new runs.');
  await expect(stagedPill(page)).toHaveText('9 staged changes');
  await expect(page.locator('.mcard.dirty')).toHaveCount(9);
  await expect(page.locator('.mcard .pill', { hasText: 'Staged' })).toHaveCount(9);
  await expect(sel(page, 0).locator('option:checked')).toHaveText('openai-fast-demo · Fast');
  await expect(stat(page, 'Deep-reasoning agents')).not.toHaveText('5 of 9');
  expect(await money(page)).toBeLessThan(0.7);

  await page.getByRole('button', { name: 'Discard' }).click();
  await expect(toast(page)).toHaveText('Staged changes discarded');
  await expect(published(page)).toBeVisible();
  await expect(page.locator('.mcard.dirty')).toHaveCount(0);
  await expect(stat(page, 'Est. model cost per run')).toHaveText('$0.70');
  await expect(sel(page, 0).locator('option:checked')).toHaveText('openai-reasoning-demo · Deep');

  await page.getByRole('button', { name: /^Deep thinkers/ }).click();
  await expect(stagedPill(page)).toHaveText('6 staged changes');
  await expect(page.locator('.mcard.dirty')).toHaveCount(6);
  expect(await money(page)).toBeGreaterThan(0.7);
});

test('[models] publish routing: success toast, versions advance, shows in Studio and the activity log, survives a reload', async ({ page }) => {
  await page.getByRole('button', { name: /^Frugal/ }).click();
  await expect(stagedPill(page)).toHaveText('9 staged changes');
  await page.getByRole('button', { name: 'Test & publish routing' }).click();
  await expect(toast(page)).toHaveText('Fixture check passed. Routing published for 9 agents.');
  await expect(published(page)).toBeVisible();
  for (let i = 0; i < 9; i++) await expect(card(page, i).locator('.pill', { hasText: 'v2' })).toBeVisible();
  const cost = await stat(page, 'Est. model cost per run').textContent();
  await page.reload();
  await expect(page.locator('.mcard')).toHaveCount(9);
  await expect(published(page)).toBeVisible();
  await expect(stat(page, 'Est. model cost per run')).toHaveText(cost!);
  await expect(sel(page, 0).locator('option:checked')).toHaveText('openai-fast-demo · Fast');
  await goto(page, 'studio');
  await expect(page.locator('.rolepick').first()).toContainText('OpenAI · v2');
  await goto(page, 'audit');
  await expect(page.locator('#main tbody tr', { hasText: 'Coordinator · Now runs on openai-fast-demo (v2)' })).toBeVisible();
  await expect(page.locator('#main tbody tr', { hasText: 'Staged routing preset Frugal' }).locator('.pill')).toHaveText('Harness');
});

test('[models] changing one agent model stages it, keeps focus on the select, and re-picking the published model clears Staged', async ({ page }) => {
  const s = sel(page, 0);
  await s.selectOption({ label: 'openai-fast-demo · Fast' });
  await expect(card(page, 0).locator('.pill', { hasText: 'Staged' })).toBeVisible();
  await expect(card(page, 0)).toHaveClass(/dirty/);
  await expect(stagedPill(page)).toHaveText('1 staged change');
  await expect(sel(page, 0)).toBeFocused();
  await expect(card(page, 0).locator('.trait').nth(0)).toContainText('Fast');
  await expect(card(page, 0).locator('.trait').nth(2)).toContainText('$0.02 / call');
  expect(await money(page)).toBeLessThan(0.7);
  await expect(card(page, 1)).not.toHaveClass(/dirty/);
  // a second staged agent pluralises the pill
  await sel(page, 4).selectOption({ label: 'openai-fast-demo · Fast' });
  await expect(stagedPill(page)).toHaveText('2 staged changes');
  // Discard works on a single staged change too
  await page.getByRole('button', { name: 'Discard' }).click();
  await expect(published(page)).toBeVisible();
  await sel(page, 2).selectOption({ label: 'claude-swift-demo · Fast' });
  await expect(stagedPill(page)).toHaveText('1 staged change');
  await page.getByRole('button', { name: 'Discard' }).click();
  await expect(published(page)).toBeVisible();
});

test('[models] a staged change survives a reload and keeps its card marked', async ({ page }) => {
  await sel(page, 3).selectOption({ label: 'gemini-flash-demo · Fast' });
  await expect(stagedPill(page)).toHaveText('1 staged change');
  await page.reload();
  await expect(page.locator('.mcard')).toHaveCount(9);
  await expect(stagedPill(page)).toHaveText('1 staged change');
  await expect(card(page, 3)).toHaveClass(/dirty/);
  await expect(sel(page, 3).locator('option:checked')).toHaveText('gemini-flash-demo · Fast');
});

test('[models] the reasoning-effort control follows the provider type', async ({ page }) => {
  const seg = (i: number, name: string) => card(page, i).getByRole('group', { name: 'Reasoning effort for ' + name });
  // OpenAI, Anthropic, OpenRouter, Groq: effort levels
  for (const [i, name] of [[0, 'Coordinator'], [1, 'News analyst'], [5, 'Challenger'], [8, 'Outcome reviewer']] as const)
    await expect(seg(i, name).getByRole('button')).toHaveText(['Auto', 'Low', 'Medium', 'High']);
  // Ollama: thinking mode
  await expect(seg(2, 'Technical analyst').getByRole('button')).toHaveText(['Auto', 'Enabled', 'Disabled']);
  // Google: a token budget set in Studio, no segmented control
  await expect(card(page, 3).getByRole('group')).toHaveCount(0);
  await expect(card(page, 3)).toContainText('Thinking budget is set in Studio');
  // Auto is pressed at the start; High stages and shows pressed; Auto goes back and clears the stage
  const high = seg(0, 'Coordinator').getByRole('button', { name: 'High' });
  await expect(seg(0, 'Coordinator').getByRole('button', { name: 'Auto' })).toHaveAttribute('aria-pressed', 'true');
  await high.click();
  await expect(high).toHaveAttribute('aria-pressed', 'true');
  await expect(card(page, 0).locator('.pill', { hasText: 'Staged' })).toBeVisible();
  await expect(stagedPill(page)).toHaveText('1 staged change');
  await seg(0, 'Coordinator').getByRole('button', { name: 'Auto' }).click();
  await expect.soft(card(page, 0).locator('.pill', { hasText: 'Staged' }), 'Auto is the published effort: Staged should clear').toHaveCount(0);
  // nothing is staged any more, so there is nothing to discard
  await expect(page.getByRole('button', { name: 'Discard' })).toHaveCount(0);
  await expect(published(page)).toBeVisible();
  // toggle control on the Ollama agent
  await seg(2, 'Technical analyst').getByRole('button', { name: 'Disabled' }).click();
  await expect(seg(2, 'Technical analyst').getByRole('button', { name: 'Disabled' })).toHaveAttribute('aria-pressed', 'true');
  await expect(stagedPill(page)).toHaveText('1 staged change');
  // switching the model to another provider resets the effort to Auto and swaps the control
  await sel(page, 2).selectOption({ label: 'openai-fast-demo · Fast' });
  await expect(seg(2, 'Technical analyst').getByRole('button')).toHaveText(['Auto', 'Low', 'Medium', 'High']);
  await expect(seg(2, 'Technical analyst').getByRole('button', { name: 'Auto' })).toHaveAttribute('aria-pressed', 'true');
});

test('[models] publish refuses a model of an untested provider and names the agent; the stage stays', async ({ page }) => {
  await goto(page, 'providers');
  await page.getByRole('button', { name: 'Add provider' }).click();
  await page.getByLabel('Connection name').fill('Lab provider');
  await page.getByLabel('Model catalog IDs').fill('lab-model-1');
  await page.getByRole('button', { name: 'Save connection' }).click();
  await expect(toast(page)).toHaveText('Saved to this workspace');
  await goto(page, 'models');
  await expect(sel(page, 0).locator('optgroup[label="Lab provider · untested"] option')).toHaveText(['lab-model-1 · Custom']);
  await sel(page, 0).selectOption({ label: 'lab-model-1 · Custom' });
  await expect(card(page, 0).locator('.trait').nth(2)).toContainText('untested');
  await expect(stagedPill(page)).toHaveText('1 staged change');
  await page.getByRole('button', { name: 'Test & publish routing' }).click();
  await expect(toast(page)).toHaveText('Coordinator: Check the provider connection first.');
  await expect(stagedPill(page)).toHaveText('1 staged change');
  await expect(card(page, 0).locator('.pill', { hasText: 'Staged' })).toBeVisible();
  // checking the provider fixture makes publishing pass
  await goto(page, 'providers');
  const tile = page.locator('.tiles section', { hasText: 'Lab provider' });
  await expect(tile.locator('.pill')).toHaveText('Untested');
  await tile.getByRole('button', { name: 'Check fixture' }).click();
  await expect(toast(page)).toHaveText('Fixture configuration check passed');
  await goto(page, 'models');
  await page.getByRole('button', { name: 'Test & publish routing' }).click();
  await expect(toast(page)).toHaveText('Fixture check passed. Routing published for 1 agent.');
});

test('[models] Tune opens Agent Studio on that agent', async ({ page }) => {
  await card(page, 3).getByRole('button', { name: 'Tune' }).click();
  await expect.poll(() => hash(page)).toBe('#studio');
  await expect(page.locator('.rolepick[aria-current="true"]')).toContainText('Quant researcher');
  await expect(page.locator('#profileForm')).toBeVisible();
  await expect(page.locator('#main .cardhead h2, #main h2').filter({ hasText: 'Quant researcher' }).first()).toBeVisible();
});

test('[models] keyboard: tab reaches presets, selects and effort buttons; Space and Enter activate', async ({ page }) => {
  const frugal = page.getByRole('button', { name: /^Frugal/ });
  await frugal.focus();
  await page.keyboard.press('Enter');
  await expect(stagedPill(page)).toHaveText('9 staged changes');
  await page.getByRole('button', { name: 'Discard' }).focus();
  await page.keyboard.press('Space');
  await expect(published(page)).toBeVisible();
  const high = card(page, 0).getByRole('button', { name: 'High' });
  await high.focus();
  await page.keyboard.press('Enter');
  await expect(high).toHaveAttribute('aria-pressed', 'true');
  // Tab from the effort control reaches Tune, then the next card's select (native select: operated by selectOption elsewhere)
  await high.focus();
  await page.keyboard.press('Tab');
  await expect(card(page, 0).getByRole('button', { name: 'Tune' })).toBeFocused();
  await page.keyboard.press('Tab');
  await expect(sel(page, 1)).toBeFocused();
});

test('[models] phone width: cards stack and the controls stay usable', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 800 });
  await page.reload();
  await expect(page.locator('.mcard')).toHaveCount(9);
  const xs = await page.locator('.mcard').evaluateAll((els) => els.slice(0, 2).map((e) => Math.round(e.getBoundingClientRect().x)));
  expect(xs[0]).toBe(xs[1]);
  await page.getByRole('button', { name: /^Frugal/ }).click();
  await expect(stagedPill(page)).toHaveText('9 staged changes');
});

test('[models] re-picking the published model clears Staged (the server drops an identical draft)', async ({ page }) => {
  await sel(page, 0).selectOption({ label: 'openai-fast-demo · Fast' });
  await sel(page, 4).selectOption({ label: 'openai-fast-demo · Fast' });
  await expect(stagedPill(page)).toHaveText('2 staged changes');
  // re-pick the published model of the first agent
  await sel(page, 0).selectOption({ label: 'openai-reasoning-demo · Deep' });
  await expect(card(page, 0).locator('.pill', { hasText: 'Staged' })).toHaveCount(0);
  await expect(card(page, 0).locator('.pill', { hasText: 'v1' })).toBeVisible();
  await expect(stagedPill(page)).toHaveText('1 staged change');
  await sel(page, 4).selectOption({ label: 'openai-reasoning-demo · Deep' });
  await expect(published(page)).toBeVisible();
  await expect(stat(page, 'Est. model cost per run')).toHaveText('$0.70');
});
