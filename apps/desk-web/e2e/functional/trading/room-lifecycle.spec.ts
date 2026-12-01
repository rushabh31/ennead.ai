/** Agent Room: the call card, approve / decline, the run's life (accepted, partial fill, open, exiting, closed), new runs. */
import { expect, test } from '@playwright/test';
import {
  approveBtn, declineBtn, dialog, go, main, open, pauseAtStatus, pickerLabel, picker, playBtn, runPill, switchBook, tick, toast, until,
} from './h';

const side = (p: import('@playwright/test').Page) => p.locator('.roomside');

test.describe('[trading][room] call card', () => {
  test('awaiting the call: pill, call card terms, approve and decline, no stream to play', async ({ page }) => {
    await open(page, 'room');
    await expect(page.locator('#roomLive .runhead').getByText('Waiting for you')).toBeVisible();
    expect(await pickerLabel(page)).toBe('R-1042 · Review ready');
    const card = page.getByRole('region', { name: 'Decision for you' });
    await expect(card).toContainText('Buy 40 KITE at up to $50.05?');
    await expect(card).toContainText('Paper account · Event-driven equities · limit order, day only');
    await expect(card.locator('.quad')).toContainText('Cash to reserve');
    await expect(card.locator('.quad')).toContainText('$2,003.00');
    await expect(card.locator('.quad')).toContainText('$49.50');
    await expect(card.locator('.quad')).toContainText('−$24.80');
    await expect(card.locator('.quad')).toContainText('your limit $25.00');
    await expect(card.locator('.quad')).toContainText('−$46.60');
    await expect(card.locator('.quad')).toContainText('your limit $55.00');
    // v8 call card: "Where the crew stands · N support · M object · K on standby"
    await expect(card).toContainText('6 support · 1 object · 2 on standby');
    await expect(card).toContainText('If this expires, nothing is sent.');
    await expect(card).toContainText(/expires 10:15/);
    await expect(approveBtn(page)).toBeEnabled();
    await expect(declineBtn(page)).toBeEnabled();
    await expect(declineBtn(page)).toContainText('Nothing is sent. The $0.67 of research stays with the run.');
    await expect(playBtn(page)).toContainText('Waiting for your call');
    await expect(playBtn(page)).toBeDisabled();
    await expect(page.getByRole('button', { name: 'Flatten position' })).toBeDisabled();
    await expect(page.locator('#roomLive .stat').filter({ hasText: 'Position' })).toContainText('Flat');
  });

  test('trade plan v1, strategy duel and the Challenger dissent are on the side column', async ({ page }) => {
    await open(page, 'room');
    const s = side(page);
    await expect(s).toContainText('Trade plan');
    await expect(s).toContainText('Target 2 · sell 15');
    await expect(s).toContainText('51.10 · +$16.05');
    await expect(s).toContainText('Target 1 · sell 25');
    await expect(s).toContainText('50.75 · +$18.00');
    await expect(s).toContainText('Stop · sell all');
    await expect(s).toContainText('49.50 · −$24.80');
    await expect(s).toContainText(/thesis ends if/i);
    await expect(s).toContainText('Why this strategy');
    await expect(s).toContainText('Event continuation v5');
    await expect(s).toContainText('Runner-up · Range breakout v2');
    await expect(s).toContainText('Challenger’s dissent');
    await expect(s).toContainText('A stop can fill well below its trigger.');
  });

  test('approve: toast, status walks Accepted, Partial fill, Open, Exiting, Closed and the call card follows', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await expect(approveBtn(page)).toHaveCount(0);
    await pauseAtStatus(page, 'Accepted');
    await expect(page.locator('#roomLive .runhead')).toContainText('Entry fill');
    await expect(page.locator('#roomLive .runhead .stat').filter({ hasText: 'Position' })).toContainText('Flat');
    await expect(side(page)).toContainText('You approved the paper order at 10:10 ET.');
    // reference: nothing is held yet, so there is nothing to flatten while the entry is only working
    await expect(page.getByRole('button', { name: 'Flatten position' })).toBeDisabled();

    await playBtn(page).click();
    await pauseAtStatus(page, 'Partial fill');
    await expect(page.getByRole('button', { name: 'Flatten position' })).toBeEnabled();
    await expect(page.locator('#roomLive .runhead')).toContainText('16 sh');
    await expect(page.locator('#roomLive .runhead')).toContainText('Last 24 shares');

    await playBtn(page).click();
    await pauseAtStatus(page, 'Open');
    await expect(page.locator('#roomLive .runhead')).toContainText('40 sh');
    await expect(page.locator('#roomLive .runhead')).toContainText('Target 1 or stop');

    await playBtn(page).click();
    await pauseAtStatus(page, 'Exiting');
    await expect(page.locator('#roomLive .runhead')).toContainText('15 sh');
    await expect(side(page)).toContainText('Plan v2'.replace('Plan v2', 'Trade plan'));

    await playBtn(page).click();
    await pauseAtStatus(page, 'Closed');
    await expect(runPill(page)).toContainText('Closed');
    await expect(page.locator('#roomLive .runhead .stat').filter({ hasText: 'Position' })).toContainText('Flat');
    await expect(page.locator('#roomLive .runhead .stat').filter({ hasText: 'Market P&L' })).toContainText('+$27.40');
    await expect(page.locator('#roomLive .runhead .stat').filter({ hasText: 'Model spend' })).toContainText('$0.84');
    await expect(page.getByRole('button', { name: 'Flatten position' })).toBeDisabled();
    await expect(playBtn(page)).toContainText('Replay the trade');
  });

  test('decline: toast, Declined, nothing is sent, no flatten, a Declined receipt exists', async ({ page }) => {
    await open(page, 'room');
    await declineBtn(page).click();
    await expect(toast(page)).toHaveText('Declined · no order was sent');
    await expect(runPill(page)).toContainText('Declined');
    expect(await pickerLabel(page)).toBe('R-1042 · Declined');
    await expect(approveBtn(page)).toHaveCount(0);
    await expect(declineBtn(page)).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Flatten position' })).toBeDisabled();
    await expect(page.locator('#roomLive .runhead .stat').filter({ hasText: 'Position' })).toContainText('Flat');
    await page.reload();
    await expect(runPill(page)).toContainText('Declined');
  });

  test('paused mandate: approve is disabled with the reason, and re-enabled after resume', async ({ page }) => {
    await open(page, 'mandates');
    await page.getByRole('button', { name: 'Pause new entries' }).click();
    await expect(toast(page)).toHaveText('New entries paused. Open positions keep their protection.');
    await go(page, 'room');
    await expect(approveBtn(page)).toBeDisabled();
    await expect(side(page)).toContainText('Mandate is paused.');
    await expect(declineBtn(page)).toBeEnabled();
    await go(page, 'mandates');
    await page.getByRole('button', { name: 'Resume entries' }).click();
    await go(page, 'room');
    await expect(approveBtn(page)).toBeEnabled();
    await expect(side(page)).not.toContainText('Mandate is paused.');
  });

  test('research-only mandate: approve is refused with the reason', async ({ page }) => {
    await open(page, 'mandates');
    await page.getByRole('button', { name: 'Edit limits' }).click();
    await dialog(page).getByLabel('Execution authority').selectOption({ label: 'Research only' });
    await dialog(page).getByRole('button', { name: 'Save mandate' }).click();
    await expect(dialog(page)).toBeHidden();
    await go(page, 'room');
    await expect(approveBtn(page)).toBeDisabled();
    await expect(side(page)).toContainText(/research-only/i);
  });
});

test.describe('[trading][room] new research run and the run picker', () => {
  test('dialog: fields, defaults, Escape closes and returns focus to the opener', async ({ page }) => {
    await open(page, 'room');
    const opener = page.getByRole('button', { name: 'New research run' }).first();
    await opener.click();
    const d = dialog(page);
    await expect(d.getByRole('heading', { name: 'Start a research run' })).toBeVisible();
    await expect(d.getByLabel('Mandate')).toHaveValue(/.+/);
    await expect(d.getByLabel('Mandate').locator('option:checked')).toHaveText('Event-driven equities');
    await expect(d.getByLabel('Market snapshot')).toHaveValue('Earnings session');
    await expect(d.getByLabel('Market snapshot').locator('option')).toHaveText(['Earnings session', 'Wide-spread session']);
    await expect(d).toContainText('Runs use frozen market evidence and simulated model responses.');
    await page.keyboard.press('Escape');
    await expect(d).toBeHidden();
    await expect(opener).toBeFocused();
  });

  const head = (p: import('@playwright/test').Page) => p.locator('#roomLive .runhead');

  test('earnings snapshot: the crew researches then waits for your call; both runs are in the picker', async ({ page }) => {
    await open(page, 'room');
    await page.getByRole('button', { name: 'New research run' }).first().click();
    await dialog(page).getByRole('button', { name: 'Start the crew' }).click();
    await expect(toast(page)).toHaveText('The crew is on it');
    await expect(dialog(page)).toBeHidden();
    await expect(head(page)).toContainText('R-1043');
    await expect(head(page)).toContainText('Evidence');
    await expect(picker(page).locator('option')).toHaveText(['R-1043 · Researching', 'R-1042 · Review ready']);
    await until(page, 'Waiting for you', head(page));
    await expect(picker(page).locator('option').first()).toHaveText('R-1043 · Review ready');
    await expect(approveBtn(page)).toBeEnabled();
    await expect(page.getByRole('region', { name: 'Decision for you' })).toContainText('Buy 40 KITE');
  });

  test('the picker selects the run that was just started', async ({ page }) => {
    await open(page, 'room');
    await page.getByRole('button', { name: 'New research run' }).first().click();
    await dialog(page).getByRole('button', { name: 'Start the crew' }).click();
    await expect(head(page)).toContainText('R-1043');
    await expect(picker(page)).toHaveValue(/1043$/);
  });

  test('the picker switches the whole room between runs and survives a reload', async ({ page }) => {
    await open(page, 'room');
    await page.getByRole('button', { name: 'New research run' }).first().click();
    await dialog(page).getByRole('button', { name: 'Start the crew' }).click();
    await expect(head(page)).toContainText('R-1043');
    await picker(page).selectOption({ label: 'R-1042 · Review ready' });
    await expect(head(page)).toContainText('R-1042');
    await expect(head(page)).toContainText('Waiting for you');
    await expect(approveBtn(page)).toBeEnabled();
    await picker(page).selectOption({ index: 0 });
    await expect(head(page)).toContainText('R-1043');
    await page.reload();
    await expect(picker(page).locator('option')).toHaveCount(2);
  });

  test('wide-spread snapshot abstains with its reason, without a call card', async ({ page }) => {
    await open(page, 'room');
    await page.getByRole('button', { name: 'New research run' }).first().click();
    await dialog(page).getByLabel('Market snapshot').selectOption('Wide-spread session');
    await dialog(page).getByRole('button', { name: 'Start the crew' }).click();
    await expect(toast(page)).toHaveText('A research gate blocked the entry');
    await expect(main(page).getByText('Spread of 24 bp exceeds the 15 bp ceiling.').first()).toBeVisible();
    await expect(head(page)).toContainText('R-1043');
    await expect(picker(page).locator('option').first()).toHaveText('R-1043 · Abstained');
    await expect(page.getByRole('region', { name: 'Decision for you' })).toHaveCount(0);
    await expect(approveBtn(page)).toHaveCount(0);
  });

  test('a run started under a paused mandate says so in the dialog and is refused', async ({ page }) => {
    await open(page, 'mandates');
    await page.getByRole('button', { name: 'Pause new entries' }).click();
    await go(page, 'room');
    await page.getByRole('button', { name: 'New research run' }).first().click();
    await expect(dialog(page).getByLabel('Mandate').locator('option:checked')).toContainText('Paused');
    await dialog(page).getByRole('button', { name: 'Start the crew' }).click();
    await expect(toast(page)).toHaveText(/paused/i);
  });

  test('new run is refused in the locked live book and sends you to Live access', async ({ page }) => {
    await open(page, 'room');
    await switchBook(page, 'Live');
    await expect(approveBtn(page, 'live')).toBeVisible();
    await page.getByRole('button', { name: 'New research run' }).first().click();
    await expect(toast(page)).toHaveText('Live trading is locked. Finish live access setup first.');
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#golive');
  });
});
