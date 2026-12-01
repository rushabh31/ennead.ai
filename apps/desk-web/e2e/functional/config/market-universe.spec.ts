/**
 * The market universe editor (R5-2): the Alpaca integration dialog on Broker connections lists the venue symbols a
 * Market run may trade, saves them, and the new-run dialog offers exactly those symbols.
 */
import { expect, test, type Page } from '@playwright/test';
import { dialog, goto, open, toast } from './helpers';

const universe = (page: Page) => dialog(page).getByRole('form', { name: 'Market symbols' });

async function openAlpaca(page: Page) {
  await open(page, 'brokers');
  await page.locator('[data-do="broker"][data-arg="Alpaca"]').click();
  await expect(dialog(page).getByRole('heading', { name: 'Alpaca integration' })).toBeVisible();
}

async function marketSymbolsInNewRun(page: Page) {
  await goto(page, 'room');
  await page.getByRole('button', { name: 'New research run' }).first().click();
  await dialog(page).getByLabel('Price source').selectOption('market');
}

test.describe('[config][brokers] market universe', () => {
  test('the Alpaca dialog keeps the integration form and adds the market symbols form; other brokers do not', async ({ page }) => {
    await openAlpaca(page);
    await expect(dialog(page).locator('#brokerForm')).toBeVisible();
    await expect(universe(page)).toBeVisible();
    // empty until set (contract); the feed defaults to IEX, which is indicative
    await expect(universe(page).getByLabel('Symbols')).toHaveValue('');
    await expect(universe(page).getByLabel('Data feed')).toHaveValue('iex');
    await expect(universe(page)).toContainText('IEX quotes come from one exchange and are indicative');
    await page.keyboard.press('Escape');
    await page.locator('[data-do="broker"][data-arg="Robinhood MCP"]').click();
    await expect(dialog(page).locator('#brokerForm')).toBeVisible();
    await expect(universe(page)).toHaveCount(0);
  });

  test('saving normalises the symbols (upper case, de-duplicated, sorted) and the new-run dialog offers them', async ({ page }) => {
    await openAlpaca(page);
    await universe(page).getByLabel('Symbols').fill('msft, aapl  kite,MSFT');
    await universe(page).getByRole('button', { name: 'Save symbols' }).click();
    await expect(toast(page)).toHaveText('Market symbols saved');
    await expect(universe(page).getByLabel('Symbols')).toHaveValue('AAPL, KITE, MSFT');
    await page.keyboard.press('Escape');
    await marketSymbolsInNewRun(page);
    await expect(dialog(page).getByLabel('Symbol').locator('option')).toHaveText(['AAPL', 'KITE', 'MSFT']);
    // the saved universe is read again when the dialog reopens
    await page.keyboard.press('Escape');
    await goto(page, 'brokers');
    await page.locator('[data-do="broker"][data-arg="Alpaca"]').click();
    await expect(universe(page).getByLabel('Symbols')).toHaveValue('AAPL, KITE, MSFT');
  });

  test('a symbol the venue cannot have is refused with the server message and nothing changes', async ({ page }) => {
    await openAlpaca(page);
    await universe(page).getByLabel('Symbols').fill('KITE, BAD$SYM');
    await universe(page).getByRole('button', { name: 'Save symbols' }).click();
    await expect(universe(page)).toContainText('BAD$SYM is not a venue symbol.');
    await page.keyboard.press('Escape');
    await marketSymbolsInNewRun(page);
    await expect(dialog(page)).toContainText('No symbols in the market universe yet.');
  });

  test('the feed is saved with the symbols and read back (SIP drops the indicative note)', async ({ page }) => {
    await openAlpaca(page);
    await universe(page).getByLabel('Symbols').fill('KITE');
    await universe(page).getByLabel('Data feed').selectOption('sip');
    await expect(universe(page)).not.toContainText('IEX quotes come from one exchange and are indicative');
    await universe(page).getByRole('button', { name: 'Save symbols' }).click();
    await expect(toast(page)).toHaveText('Market symbols saved');
    const [put] = await page.evaluate(() =>
      (window as unknown as { __deskMock: { calls: { operation: string; body: unknown }[] } }).__deskMock.calls.filter((c) => c.operation === 'putMarketUniverse').map((c) => c.body),
    );
    expect(put).toEqual({ symbols: ['KITE'], feed: 'sip' });
    await page.keyboard.press('Escape');
    await page.locator('[data-do="broker"][data-arg="Alpaca"]').click();
    await expect(universe(page).getByLabel('Data feed')).toHaveValue('sip');
  });

  test('an empty universe (the default): the new-run dialog explains, links to Broker connections and cannot start a Market run', async ({ page }) => {
    await open(page, 'room');
    await marketSymbolsInNewRun(page);
    const d = dialog(page);
    await expect(d).toContainText('No symbols in the market universe yet.');
    await expect(d.getByLabel('Symbol')).toHaveCount(0);
    await expect(d.getByRole('button', { name: 'Start the crew' })).toBeDisabled();
    // switching back to the recorded session can still start
    await d.getByLabel('Price source').selectOption('fixture');
    await expect(d.getByRole('button', { name: 'Start the crew' })).toBeEnabled();
    await d.getByLabel('Price source').selectOption('market');
    await d.getByRole('link', { name: 'Open Broker connections' }).click();
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#brokers');
    await expect(d).toBeHidden();
  });

  test('a failed universe read is shown in the new-run dialog, which then cannot start a Market run', async ({ page }) => {
    await open(page, 'room');
    await page.evaluate(() =>
      (window as unknown as { __deskMock: { failNext: (op: string, s: number, c: string, m: string) => void } }).__deskMock.failNext(
        'getMarketUniverse',
        503,
        'UNAVAILABLE',
        'Market data is unavailable.',
      ),
    );
    await page.getByRole('button', { name: 'New research run' }).first().click();
    await dialog(page).getByLabel('Price source').selectOption('market');
    await expect(dialog(page)).toContainText('Market data is unavailable.');
    await expect(dialog(page).getByRole('button', { name: 'Start the crew' })).toBeDisabled();
  });
});
