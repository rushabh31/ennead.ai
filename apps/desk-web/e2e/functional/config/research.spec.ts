import { expect, test, type Page } from '@playwright/test';
import { closePaperTrade, dialog, goto, hash, open, setEnv, toast } from './helpers';

const d = (page: Page) => page.locator('#dialog');

test.describe('[strategies]', () => {
  test.beforeEach(async ({ page }) => {
    await open(page, 'strategies');
    await expect(page.locator('.tiles section')).toHaveCount(3);
  });

  test('tiles show version, horizon, observed score and validation stage', async ({ page }) => {
    const tiles = page.locator('.tiles section');
    await expect(tiles.locator('h2')).toHaveText(['Event continuation', 'Range breakout', 'Trend following']);
    // deviation strategy-version-label: the Target 2 strategy is @5 (rulings §13)
    await expect(tiles.nth(0)).toContainText('Version 5 · research fixture');
    await expect(tiles.nth(1)).toContainText('Version 2 · research fixture');
    await expect(tiles.nth(2)).toContainText('Version 4 · research fixture');
    // deviation strategy-score-unscored: @5 has no scored run yet, so the server sends no observed score
    await expect(tiles.nth(0).locator('.row', { hasText: 'Observed score' })).toContainText('—');
    await expect(tiles.nth(0).locator('.row', { hasText: 'Horizon' })).toContainText('Intraday');
    for (const [i, bp] of [[1, '6 bp'], [2, '-2 bp']] as const) {
      await expect(tiles.nth(i).locator('.row', { hasText: 'Observed score' })).toContainText(bp);
      await expect(tiles.nth(i).locator('.row', { hasText: 'Horizon' })).toContainText('Intraday');
    }
    await expect(tiles.nth(0).locator('.row', { hasText: 'Validation stage' }).locator('.pill')).toHaveText('Paper certified');
    await expect(tiles.nth(1).locator('.row', { hasText: 'Validation stage' }).locator('.pill')).toHaveText('Research');
    await expect(tiles.nth(2).locator('.row', { hasText: 'Validation stage' }).locator('.pill')).toHaveText('Research');
    await expect(tiles.nth(0)).toContainText('S1');
  });

  // deviation strategy-version-label: the Target 2 strategy is @5 (rulings §13)
  for (const [i, name, v] of [[0, 'Event continuation', 5], [1, 'Range breakout', 2], [2, 'Trend following', 4]] as const) {
    test(`strategy card ${name}: dialog content, Compare in evaluation lab, Escape returns focus`, async ({ page }) => {
      const btn = page.locator('.tiles section').nth(i).getByRole('button', { name: 'Strategy card' });
      await btn.click();
      await expect(page.locator('#dialogTitle')).toHaveText(`${name} v${v}`);
      for (const label of ['Inputs', 'Invalidation', 'Validation']) {
        const row = d(page).locator('.row').filter({ has: page.getByText(label, { exact: true }) });
        await expect(row).toBeVisible();
        expect(((await row.innerText()).replace(label, '')).trim().length).toBeGreaterThan(2);
      }
      // deviation strategy-score-unscored: the note is the latest scored run's, so the unscored @5 card has none
      if (v === 5) await expect(d(page).locator('p.muted')).toBeEmpty();
      else await expect(d(page).locator('p.muted')).not.toBeEmpty();
      await expect(d(page).locator('.pill').first()).toBeVisible();
      await page.keyboard.press('Escape');
      await expect(d(page)).toBeHidden();
      await expect(btn).toBeFocused();
      await btn.click();
      await d(page).getByRole('link', { name: 'Compare in evaluation lab' }).click();
      await expect.poll(() => hash(page)).toBe('#lab');
      await expect(d(page)).toBeHidden();
      await expect(page.locator('#main h1')).toContainText('Evaluation lab');
    });
  }

  test('the strategy card is reachable with the keyboard only', async ({ page }) => {
    const btn = page.locator('.tiles section').nth(1).getByRole('button', { name: 'Strategy card' });
    await btn.focus();
    await page.keyboard.press('Enter');
    await expect(page.locator('#dialogTitle')).toHaveText('Range breakout v2');
    await page.keyboard.press('Escape');
    await expect(btn).toBeFocused();
  });
});

test.describe('[lab]', () => {
  test.beforeEach(async ({ page }) => {
    await open(page, 'lab');
  });
  const rows = (page: Page) => page.locator('#main table tbody tr');

  test('empty state, then Earnings and Wide-spread comparisons add three rows each, newest first', async ({ page }) => {
    await expect(page.getByText('Run a comparison to see illustrative cost differences on identical triggers.')).toBeVisible();
    await expect(page.locator('#evalForm [name=dataset] option')).toHaveText(['Earnings session', 'Wide-spread session']);
    await expect(page.locator('#evalForm [name=capital]')).toHaveValue('2050');
    await page.getByRole('button', { name: 'Run fixture comparison' }).click();
    await expect(toast(page)).toHaveText('Saved to this workspace');
    await expect(rows(page)).toHaveCount(3);
    await expect(page.locator('#main table thead th')).toHaveText(['Dataset', 'Variant', 'Net result', 'Trades']);
    const expected = [['Baseline', '$27.24'], ['News analyst', '$27.08'], ['Full team', '$26.40']];
    for (const [i, [variant, net]] of expected.entries()) {
      await expect(rows(page).nth(i).locator('td').nth(0)).toHaveText('Earnings session');
      await expect(rows(page).nth(i).locator('td').nth(1)).toHaveText(variant!);
      await expect(rows(page).nth(i).locator('td').nth(2)).toHaveText(net!);
      await expect(rows(page).nth(i).locator('td').nth(3)).toHaveText('1');
    }
    await expect(page.getByText('Run a comparison to see')).toHaveCount(0);
    // second dataset
    await page.locator('#evalForm [name=dataset]').selectOption('Wide-spread session');
    await page.getByRole('button', { name: 'Run fixture comparison' }).click();
    await expect(rows(page)).toHaveCount(6);
    const wide = [['Baseline', '$0.00'], ['News analyst', '−$0.16'], ['Full team', '−$0.84']];
    for (const [i, [variant, net]] of wide.entries()) {
      await expect(rows(page).nth(i).locator('td').nth(0)).toHaveText('Wide-spread session');
      await expect(rows(page).nth(i).locator('td').nth(1)).toHaveText(variant!);
      await expect(rows(page).nth(i).locator('td').nth(2)).toHaveText(net!);
      await expect(rows(page).nth(i).locator('td').nth(3)).toHaveText('0');
    }
    // the older run is below
    await expect(rows(page).nth(3).locator('td').nth(0)).toHaveText('Earnings session');
    // form is reset after a run
    await expect(page.locator('#evalForm [name=dataset]')).toHaveValue('Earnings session');
    // persists and shows in the activity log
    await page.reload();
    await expect(rows(page)).toHaveCount(6);
    await goto(page, 'audit');
    await expect(page.locator('#main tbody tr', { hasText: 'Completed fixture comparison · Wide-spread session' }).first().locator('.pill')).toHaveText('Research');
    await expect(page.locator('#main tbody tr', { hasText: 'Completed fixture comparison · Earnings session' }).first()).toBeVisible();
  });

  test('starting capital below the minimum is blocked by the form', async ({ page }) => {
    const cap = page.locator('#evalForm [name=capital]');
    await cap.fill('1000');
    await page.getByRole('button', { name: 'Run fixture comparison' }).click();
    await expect(cap).toHaveJSProperty('validity.rangeUnderflow', true);
    await expect(page.getByText('Run a comparison to see')).toBeVisible();
    await cap.fill('5000.50');
    await page.getByRole('button', { name: 'Run fixture comparison' }).click();
    await expect(toast(page)).toHaveText('Saved to this workspace');
  });

  test('keyboard: the form submits with Enter from the capital field', async ({ page }) => {
    await page.locator('#evalForm [name=capital]').focus();
    await page.keyboard.press('Enter');
    await expect(rows(page)).toHaveCount(3);
  });

  test('phone width: the form and the table are reachable and the table stacks or scrolls inside its card', async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 800 });
    await page.reload();
    await page.getByRole('button', { name: 'Run fixture comparison' }).click();
    await expect(rows(page)).toHaveCount(3);
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    expect(overflow).toBeLessThanOrEqual(1);
  });
});

test.describe('[performance]', () => {
  const kpi = (page: Page, label: string) => page.locator('.kpi', { hasText: label }).locator('.v');
  const num = (s: string) => Number(s.replace(/[−]/g, '-').replace(/[+$,]/g, ''));

  test('KPI tiles, equity chart and contribution table before any closed trade', async ({ page }) => {
    await open(page, 'performance');
    await expect(page.locator('#main h1')).toHaveText('Performance');
    await expect(page.locator('.head .sub, #main h1 + p').first()).toContainText('Closed fixture trades · attributed economics in USD · simulated results');
    await expect(kpi(page, 'Gross realized')).toHaveText('+$0.00');
    await expect(kpi(page, 'Broker fees')).toHaveText('$0.00');
    await expect(kpi(page, 'Model charges')).toHaveText('$0.00');
    await expect(kpi(page, 'Net contribution')).toHaveText('+$0.00');
    await expect(page.locator('.kpi', { hasText: 'Gross realized' })).toContainText('Before fees');
    await expect(page.locator('.kpi', { hasText: 'Net contribution' })).toContainText('After all allocated costs');
    await expect(page.locator('#main table thead th')).toHaveText(['Strategy', 'Closed trades', 'Gross', 'Fees', 'Model + other', 'Net']);
    const row = page.locator('#main table tbody tr');
    await expect(row).toHaveCount(1);
    await expect(row.locator('td').nth(0)).toHaveText('Event continuation v5');
    await expect(row.locator('td').nth(1)).toHaveText('0');
    await expect(page.getByRole('heading', { name: 'Account equity' })).toBeVisible();
    await expect(page.getByRole('slider', { name: /equity by day/ })).toBeVisible();
  });

  test('equity chart: range buttons, keyboard inspection', async ({ page }) => {
    await open(page, 'performance');
    const range = page.getByRole('group', { name: 'Time range' });
    await expect(range.getByRole('button', { name: '1M' })).toHaveAttribute('aria-pressed', 'true');
    await range.getByRole('button', { name: '1W' }).click();
    await expect(range.getByRole('button', { name: '1W' })).toHaveAttribute('aria-pressed', 'true');
    await expect(range.getByRole('button', { name: '1M' })).toHaveAttribute('aria-pressed', 'false');
    await range.getByRole('button', { name: '3M' }).click();
    await expect(range.getByRole('button', { name: '3M' })).toHaveAttribute('aria-pressed', 'true');
    const slider = page.getByRole('slider', { name: /equity by day/ });
    await slider.focus();
    const readout = page.locator('#main').getByText(/Hover or use|pinned|\$\d/).first();
    await expect(readout).toBeVisible();
    const before = await page.locator('#main .card', { has: slider }).innerText();
    await page.keyboard.press('ArrowLeft');
    await page.keyboard.press('ArrowLeft');
    await expect.poll(async () => page.locator('#main .card', { has: slider }).innerText()).not.toBe(before);
  });

  test('after a closed paper trade the tiles and the contribution row agree and the Desk shows the same net', async ({ page }) => {
    test.setTimeout(90_000);
    await open(page, 'desk');
    await closePaperTrade(page);
    await goto(page, 'performance');
    // the seeded KITE replay: gross +27.80, broker fees 0.40, model spend 0.84, other allocated costs 0.16
    await expect(kpi(page, 'Gross realized')).toHaveText('+$27.80');
    await expect(kpi(page, 'Broker fees')).toHaveText('$0.40');
    await expect(kpi(page, 'Model charges')).toHaveText('$0.84');
    await expect(kpi(page, 'Net contribution')).toHaveText('+$26.40');
    const netText = '+$26.40';
    const row = page.locator('#main table tbody tr').first();
    await expect(row.locator('td')).toHaveText(['Event continuation v5', '1', '+$27.80', '$0.40', '$1.00', '+$26.40']);
    expect(num('+$27.80') - num('$0.40') - num('$1.00')).toBeCloseTo(num(netText), 2);
    // the Desk and the receipt show the same net
    // v8: the Desk's net is the "Net after all costs" stat of the "Account at a glance" strip (no KPI card)
    await goto(page, 'desk');
    await expect(page.locator('[aria-label="Account at a glance"] .stat', { hasText: 'Net after all costs' }).locator('b')).toHaveText(netText);
    // the closed-trade count is no longer on the Desk in v8 (the strip has no count); it is the contribution row's
    // "1" checked above on Performance
    // the live book keeps its own numbers and is not simulated
    await setEnv(page, 'Live');
    await goto(page, 'performance');
    await expect(kpi(page, 'Net contribution')).toHaveText('+$0.00');
    await expect(page.locator('#main h1 + p, .head .sub').first()).toHaveText('Closed fixture trades · attributed economics in USD');
    await expect(page.locator('#main table tbody tr').first().locator('td').nth(1)).toHaveText('0');
  });

  test('phone width: the KPI tiles and the table fit the screen', async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 800 });
    await open(page, 'performance');
    await expect(page.locator('.kpi')).toHaveCount(4);
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    expect(overflow).toBeLessThanOrEqual(1);
  });
});
