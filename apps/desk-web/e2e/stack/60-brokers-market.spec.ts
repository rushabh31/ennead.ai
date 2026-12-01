/**
 * Both phases. Broker connections as the server lists them, the market symbols editor of the paper Alpaca integration
 * (symbols and feed saved, kept after a reload) and Market runs on paper: with an empty universe the dialog explains
 * and links to Broker connections; with symbols, starting a Market run shows whatever the server answers (no market
 * data is ingested in this stack). The universe is put back afterwards.
 */
import type { Page } from '@playwright/test';
import { activityMark, anyToast, apiSession, call, dialog, dialogTitle, expect, expectNewActivity, expectToast, get, nav, note, open, reload, response, selectedRun, test, toastMark } from './stack';

let original: { id: string; symbols: string[]; feed: string } | undefined;

async function paperAlpaca(page: Page) {
  const list = (await get(page, '/v1/connections')).items as Record<string, any>[];
  const c = list.find((x) => x.broker === 'alpaca' && x.environment === 'paper');
  expect(c, 'the seed has a paper Alpaca connection').toBeTruthy();
  return c!;
}

async function remember(page: Page): Promise<void> {
  if (original) return;
  const c = await paperAlpaca(page);
  const u = await get(page, `/v1/connections/${c.connection_id}/market-universe`);
  original = { id: c.connection_id, symbols: u.symbols, feed: u.feed ?? 'iex' };
}

test.afterAll(async ({ playwright }) => {
  if (!original) return;
  const api = await apiSession(playwright);
  try {
    await call(api, 'PUT', `/v1/connections/${original.id}/market-universe`, { symbols: original.symbols, feed: original.feed });
  } finally {
    await api.dispose();
  }
});

/** Broker connections > Alpaca > Configure integration: the dialog with the market symbols form. */
async function openAlpaca(page: Page) {
  const tile = page.locator('#main .tiles > section.card').filter({ has: page.getByRole('heading', { name: 'Alpaca', exact: true }) });
  await tile.getByRole('button', { name: 'Configure integration' }).click();
  await expect(dialogTitle(page)).toHaveText('Alpaca integration');
  const form = dialog(page).getByRole('form', { name: 'Market symbols' });
  await expect(form.locator('input[name="symbols"]')).toBeVisible();
  return form;
}

async function saveSymbols(page: Page, text: string, feed: 'iex' | 'sip'): Promise<string[]> {
  const form = await openAlpaca(page);
  await form.locator('input[name="symbols"]').fill(text);
  await form.locator('select[name="feed"]').selectOption(feed);
  const mark = await toastMark(page);
  const [res] = await Promise.all([response(page, 'PUT', /^\/v1\/connections\/[^/]+\/market-universe$/), form.getByRole('button', { name: 'Save symbols' }).click()]);
  const body = await res.json().catch(() => ({}));
  expect(res.ok(), `putMarketUniverse answered ${res.status()}: ${body?.message}`).toBe(true);
  await expectToast(page, mark, 'Market symbols saved');
  await expect(form.locator('input[name="symbols"]')).toHaveValue(body.symbols.join(', '));
  await dialog(page).getByRole('button', { name: 'Close dialog' }).click();
  return body.symbols;
}

async function openNewRunMarket(page: Page) {
  await nav(page, 'room');
  await page.locator('#main .roomtop').getByRole('button', { name: 'New research run' }).click();
  await expect(dialogTitle(page)).toHaveText('Start a research run');
  const form = dialog(page).locator('#runForm');
  await form.locator('select[name="source"]').selectOption({ label: 'Market · real quotes, wall clock' });
  await expect(form.getByText('Loading…')).toHaveCount(0);
  return form;
}

test('broker connections show the server connections; the simulator explains itself', async ({ page }, t) => {
  const list = (await get(page, '/v1/connections')).items as Record<string, any>[];
  note(t, 'connections', list.map((c) => `${c.name} ${c.broker}/${c.environment} "${c.status_label}" "${c.execution_label}"`).join(' | '));
  await open(page, 'brokers');
  const tiles = page.locator('#main .tiles > section.card');
  await expect(tiles).toHaveCount(list.length);
  for (const c of list) {
    const tl = tiles.filter({ has: page.getByRole('heading', { name: c.name, exact: true }) });
    await expect(tl).toHaveCount(1);
    await expect(tl.locator('.row').filter({ hasText: 'Status' })).toContainText(c.status_label);
    await expect(tl.locator('.row').filter({ hasText: 'Execution' })).toContainText(c.execution_label);
  }
  const sim = list.find((c) => c.broker === 'simulator');
  if (sim) {
    await tiles.filter({ has: page.getByRole('heading', { name: sim.name, exact: true }) }).getByRole('button', { name: 'Inspect simulator' }).click();
    await expect(dialogTitle(page)).toHaveText(sim.name);
    await expect(dialog(page)).toContainText('Paper engine');
    await dialog(page).getByRole('link', { name: 'View positions' }).click();
    await expect(page).toHaveURL(/#orders$/);
    await expect(dialog(page)).toBeHidden();
  }
});

test('with an empty market universe the Market run dialog explains and links to Broker connections', async ({ page }) => {
  // the harness's own reads go first, not in the middle of the app's first burst of reads
  await remember(page);
  await open(page, 'brokers');
  if (original!.symbols.length) await saveSymbols(page, '', original!.feed as 'iex' | 'sip');
  const form = await openNewRunMarket(page);
  await expect(
    form.locator('.notice').filter({
      hasText: 'No symbols in the market universe yet. Add the symbols Market runs may trade on Broker connections, in the paper Alpaca integration.',
    }),
  ).toBeVisible();
  await expect(form.locator('select[name="symbol"]')).toHaveCount(0);
  await expect(form.getByRole('button', { name: 'Start the crew' })).toBeDisabled();
  await form.getByRole('link', { name: 'Open Broker connections' }).click();
  await expect(page).toHaveURL(/#brokers$/);
  await expect(dialog(page)).toBeHidden();
  await expect(page.locator('#main h1')).toContainText('Broker');
});

test('market symbols and feed are saved by the server and survive a reload', async ({ page }, t) => {
  // the harness's own reads go first, not in the middle of the app's first burst of reads
  await remember(page);
  await open(page, 'brokers');
  const before = await activityMark(page);
  const feed = original!.feed === 'sip' ? 'iex' : 'sip';
  const saved = await saveSymbols(page, 'msft, aapl  msft', feed);
  expect(saved).toEqual(['AAPL', 'MSFT']);
  await reload(page, 'brokers');
  const form = await openAlpaca(page);
  await expect(form.locator('input[name="symbols"]')).toHaveValue('AAPL, MSFT');
  await expect(form.locator('select[name="feed"]')).toHaveValue(feed);
  const u = await get(page, `/v1/connections/${original!.id}/market-universe`);
  expect(u.symbols).toEqual(['AAPL', 'MSFT']);
  expect(u.feed).toBe(feed);
  await dialog(page).getByRole('button', { name: 'Close dialog' }).click();
  await expectNewActivity(page, t, before);
});

test('a Market run on paper shows the server outcome truthfully and nothing crashes', async ({ page, watch }, t) => {
  test.setTimeout(120_000);
  // the harness's own reads go first, not in the middle of the app's first burst of reads
  await remember(page);
  await open(page, 'brokers');
  const u = await get(page, `/v1/connections/${original!.id}/market-universe`);
  if (!u.symbols.length) await saveSymbols(page, 'AAPL, MSFT', 'iex');
  const symbols = (await get(page, `/v1/connections/${original!.id}/market-universe`)).symbols as string[];

  const form = await openNewRunMarket(page);
  const symbol = form.locator('select[name="symbol"]');
  await expect(symbol.locator('option')).toHaveText(symbols);
  await expect(form).toContainText('From the Alpaca paper market universe.');
  await expect(form).toContainText('Market runs read real quotes for the symbol on the wall clock.');
  const mark = await toastMark(page);
  const [res] = await Promise.all([response(page, 'POST', /^\/v1\/mandates\/[^/]+\/runs$/), form.getByRole('button', { name: 'Start the crew' }).click()]);
  const body = await res.json().catch(() => ({}));
  expect(res.request().postDataJSON()).toMatchObject({ run_source: 'market', symbol: symbols[0] });
  note(t, 'startRun (market) answer', `${res.status()} ${JSON.stringify(body)}`);
  const toast = await anyToast(page, mark);
  note(t, 'toast', toast);

  if (!res.ok()) {
    // a refusal: its message is the toast, the dialog stays open and can be tried again
    expect(toast).toBe(body.message);
    await expect(dialog(page)).toBeVisible();
    await expect(form.getByRole('button', { name: 'Start the crew' })).toBeEnabled();
  } else {
    expect(toast).toBe(body.status === 'Abstained' ? 'A research gate blocked the entry' : 'The crew is on it');
    await expect(page).toHaveURL(/#room$/);
    await expect.poll(() => selectedRun(page)).toMatch(new RegExp('^' + body.display_id + ' · '));
    // a Market run before its first one-minute bar says so; one with bars shows the room
    await expect(page.locator(`#main .notice:has-text("Waiting for the first one-minute bar of ${symbols[0]}."), #roomLive`).first()).toBeVisible({ timeout: 20_000 });
    note(t, 'room', (await page.locator('#main').innerText()).replace(/\s+/g, ' ').slice(0, 300));
    const run = await get(page, `/v1/runs/${body.run_id}`);
    note(t, 'market run', `${run.display_id} ${run.status} ${run.reason ?? ''}`);
  }
  expect(watch.pageErrors, 'no page errors').toEqual([]);
  await expect(page.locator('#main')).not.toBeEmpty();
});
