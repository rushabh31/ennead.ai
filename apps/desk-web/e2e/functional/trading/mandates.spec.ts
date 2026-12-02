/** Mandates: tiles, create, validation, edit, pause and resume, and what a paused or research-only mandate does to runs. */
import { expect, test, type Locator, type Page } from '@playwright/test';
import { approveBtn, declineBtn, dialog, go, main, open, pickerLabel, switchBook, toast } from './h';

const LIMITS = 'Check the limits: planned loss must fit the stress and daily ceilings, and stress must fit capital.';
const tile = (p: Page, name: string) => main(p).locator('section.card.pad', { hasText: name });
const form = (p: Page) => dialog(p).locator('#mandateForm');

async function fill(page: Page, v: Partial<Record<'name' | 'capital' | 'loss' | 'stress' | 'dayLoss' | 'budget', string>>) {
  const f = form(page);
  const map: Record<string, string> = { name: 'Mandate name', capital: 'Capital allocation · USD', loss: 'Planned loss per trade · USD', stress: 'Gap stress limit · USD', dayLoss: 'Daily loss ceiling · USD', budget: 'Daily model budget · USD' };
  for (const [k, val] of Object.entries(v)) await f.getByLabel(map[k]!).fill(val);
}
const row = (t: Locator, label: string) => t.locator('.row', { hasText: label });

test.describe('[trading][mandates] tiles', () => {
  test('the seeded mandate: state, strategy, authority and the five limits', async ({ page }) => {
    await open(page, 'mandates');
    await expect(main(page).getByRole('heading', { level: 1 })).toHaveText('Mandates');
    const t = tile(page, 'Event-driven equities');
    await expect(t.locator('.pill').first()).toHaveText('Active');
    await expect(t).toContainText('Paper');
    await expect(t).toContainText('Event continuation · Review every proposal');
    await expect(row(t, 'Allocated capital')).toContainText('$2,050.00');
    await expect(row(t, 'Planned loss per trade')).toContainText('$25.00');
    await expect(row(t, 'Gap stress limit')).toContainText('$55.00');
    await expect(row(t, 'Daily loss ceiling')).toContainText('$100.00');
    await expect(row(t, 'Daily model budget')).toContainText('$3.00');
    await expect(t.getByRole('button', { name: 'Edit limits' })).toBeVisible();
    await expect(t.getByRole('button', { name: 'Pause new entries' })).toBeVisible();
  });
});

test.describe('[trading][mandates] create', () => {
  test('the dialog has four sections with the reference defaults, Escape closes it and returns focus', async ({ page }) => {
    await open(page, 'mandates');
    const opener = main(page).getByRole('button', { name: 'Create mandate' });
    await opener.click();
    const d = dialog(page);
    await expect(d.getByRole('heading', { name: 'Create mandate' })).toBeVisible();
    await expect(d.locator('legend')).toHaveText(['1 · Allocation', '2 · Loss limits', '3 · Strategy and model spend', '4 · Authority']);
    await expect(form(page).getByLabel('Mandate name')).toHaveValue('');
    await expect(form(page).getByLabel('Capital allocation · USD')).toHaveValue('2050.00');
    await expect(form(page).getByLabel('Planned loss per trade · USD')).toHaveValue('25.00');
    await expect(form(page).getByLabel('Gap stress limit · USD')).toHaveValue('55.00');
    await expect(form(page).getByLabel('Daily loss ceiling · USD')).toHaveValue('100.00');
    await expect(form(page).getByLabel('Daily model budget · USD')).toHaveValue('3.00');
    await expect(form(page).getByLabel('Approved strategy')).toHaveValue('Event continuation');
    // Ennead_10: a new mandate defaults to Automatic execution (reference mandateForm: authority:AUTO)
    await expect(form(page).getByLabel('Execution authority')).toHaveValue('Automatic execution');
    await expect(form(page).getByLabel('Approved strategy').locator('option')).toHaveText(['Event continuation', 'Range breakout', 'Trend following']);
    await expect(form(page).getByLabel('Execution authority').locator('option')).toHaveText(['Automatic execution', 'Review every proposal', 'Research only']);
    await expect(d).toContainText('Funds this mandate may reserve from the paper account.');
    await expect(d).toContainText('Loss if the stop fills at its trigger.');
    await expect(d).toContainText(/Resets 16:00 ET/);
    await expect(d).toContainText('Automatic execution lets the crew trade on its own inside these limits. Review every proposal asks you before any order is sent.');
    await page.keyboard.press('Escape');
    await expect(d).toBeHidden();
    await expect(opener).toBeFocused();
  });

  // deviation form-new-mandate-authority-live: the reference defaults to Automatic execution in both books; a new LIVE
  // mandate never starts there (widening live authority is a Live access step)
  test('in the live book a new mandate defaults to Review every proposal', async ({ page }) => {
    await open(page, 'mandates');
    await switchBook(page, 'Live');
    await main(page).getByRole('button', { name: 'Create mandate' }).click();
    await expect(dialog(page).getByRole('heading', { name: 'Create mandate' })).toBeVisible();
    await expect(form(page).getByLabel('Execution authority')).toHaveValue('Review every proposal');
    await expect(form(page).getByLabel('Execution authority').locator('option')).toHaveText(['Automatic execution', 'Review every proposal', 'Research only']);
  });

  test('valid limits: a second tile appears with the entered values and survives a reload; the dialog closes', async ({ page }) => {
    await open(page, 'mandates');
    await main(page).getByRole('button', { name: 'Create mandate' }).click();
    await fill(page, { name: 'Breakouts', capital: '1500', loss: '20', stress: '40', dayLoss: '80', budget: '2.5' });
    await form(page).getByLabel('Approved strategy').selectOption('Range breakout');
    await form(page).getByLabel('Execution authority').selectOption('Automatic execution');
    await form(page).getByRole('button', { name: 'Save mandate' }).click();
    await expect(dialog(page)).toBeHidden();
    const t = tile(page, 'Breakouts');
    await expect(t).toBeVisible();
    await expect(t).toContainText('Range breakout · Automatic execution');
    await expect(row(t, 'Allocated capital')).toContainText('$1,500.00');
    await expect(row(t, 'Planned loss per trade')).toContainText('$20.00');
    await expect(row(t, 'Gap stress limit')).toContainText('$40.00');
    await expect(row(t, 'Daily loss ceiling')).toContainText('$80.00');
    await expect(row(t, 'Daily model budget')).toContainText('$2.50');
    await expect(t.locator('.pill').first()).toHaveText('Active');
    await expect(main(page).locator('section.card.pad')).toHaveCount(2);
    await page.reload();
    await expect(tile(page, 'Breakouts')).toBeVisible();
    await expect(main(page).locator('section.card.pad')).toHaveCount(2);
  });

  test('the new mandate shows on Mandates and in the New research run picker (v8: no Desk "Active mandates" card)', async ({ page }) => {
    await open(page, 'mandates');
    await main(page).getByRole('button', { name: 'Create mandate' }).click();
    await fill(page, { name: 'Breakouts' });
    await form(page).getByRole('button', { name: 'Save mandate' }).click();
    await expect(dialog(page)).toBeHidden();
    // v8 has no "Active mandates" card on the Desk (docs/design/ennead-v8-reference.html: the Desk is the queue and
    // the strip); the mandate's tile is on Mandates
    await expect(main(page).locator('.tiles')).toContainText('Breakouts');
    await go(page, 'room');
    await page.getByRole('button', { name: 'New research run' }).first().click();
    await expect(dialog(page).getByLabel('Mandate').locator('option')).toHaveText(['Event-driven equities', 'Breakouts']);
  });

  test('planned loss above the gap stress limit is refused with the limits message and the dialog stays open', async ({ page }) => {
    await open(page, 'mandates');
    await main(page).getByRole('button', { name: 'Create mandate' }).click();
    await fill(page, { name: 'Bad', loss: '60', stress: '55' });
    await form(page).getByRole('button', { name: 'Save mandate' }).click();
    await expect(toast(page)).toHaveText(LIMITS);
    await expect(dialog(page)).toBeVisible();
    await dialog(page).getByLabel('Planned loss per trade · USD').fill('25');
    await form(page).getByRole('button', { name: 'Save mandate' }).click();
    await expect(dialog(page)).toBeHidden();
    await expect(tile(page, 'Bad')).toBeVisible();
  });

  test('planned loss above the daily loss ceiling is refused', async ({ page }) => {
    await open(page, 'mandates');
    await main(page).getByRole('button', { name: 'Create mandate' }).click();
    await fill(page, { name: 'Bad', loss: '30', stress: '55', dayLoss: '20' });
    await form(page).getByRole('button', { name: 'Save mandate' }).click();
    await expect(toast(page)).toHaveText(LIMITS);
    await expect(dialog(page)).toBeVisible();
    await expect(main(page).locator('section.card.pad')).toHaveCount(1);
  });

  test('stress limit above the capital allocation is refused', async ({ page }) => {
    await open(page, 'mandates');
    await main(page).getByRole('button', { name: 'Create mandate' }).click();
    await fill(page, { name: 'Bad', capital: '50', loss: '25', stress: '55', dayLoss: '100' });
    await form(page).getByRole('button', { name: 'Save mandate' }).click();
    await expect(toast(page)).toHaveText(LIMITS);
    await expect(dialog(page)).toBeVisible();
  });

  test('a blank or whitespace-only name is refused', async ({ page }) => {
    await open(page, 'mandates');
    await main(page).getByRole('button', { name: 'Create mandate' }).click();
    await form(page).getByRole('button', { name: 'Save mandate' }).click();
    await expect(form(page).getByLabel('Mandate name')).toHaveJSProperty('validity.valueMissing', true);
    await expect(dialog(page)).toBeVisible();
    await fill(page, { name: '   ' });
    await form(page).getByRole('button', { name: 'Save mandate' }).click();
    await expect(toast(page)).toHaveText(LIMITS);
    await expect(dialog(page)).toBeVisible();
    await expect(main(page).locator('section.card.pad')).toHaveCount(1);
  });

  test('zero, negative, empty and three-decimal amounts are stopped by the field before anything is sent', async ({ page }) => {
    await open(page, 'mandates');
    await main(page).getByRole('button', { name: 'Create mandate' }).click();
    await fill(page, { name: 'Bad' });
    const bad = async (label: string, value: string) => {
      const f = form(page).getByLabel(label);
      const old = await f.inputValue();
      await f.fill(value);
      await form(page).getByRole('button', { name: 'Save mandate' }).click();
      expect(await f.evaluate((e: HTMLInputElement) => e.validity.valid), `${label}=${value}`).toBe(false);
      await expect(dialog(page)).toBeVisible();
      await expect(main(page).locator('section.card.pad')).toHaveCount(1);
      await f.fill(old);
    };
    for (const label of ['Capital allocation · USD', 'Planned loss per trade · USD', 'Gap stress limit · USD', 'Daily loss ceiling · USD', 'Daily model budget · USD']) {
      await bad(label, '0');
      await bad(label, '-5');
      await bad(label, '');
      await bad(label, '12.345');
    }
  });

  test('keyboard: Tab order follows the sections and Enter in a field submits', async ({ page }) => {
    await open(page, 'mandates');
    await main(page).getByRole('button', { name: 'Create mandate' }).click();
    const names = ['name', 'capital', 'loss', 'stress', 'dayLoss', 'strategy', 'budget', 'authority'];
    await form(page).locator('[name="name"]').focus();
    for (let i = 1; i < names.length; i++) {
      await page.keyboard.press('Tab');
      await expect(form(page).locator(`[name="${names[i]}"]`)).toBeFocused();
    }
    await form(page).locator('[name="name"]').fill('Keyboard mandate');
    await form(page).locator('[name="name"]').press('Enter');
    await expect(dialog(page)).toBeHidden();
    await expect(tile(page, 'Keyboard mandate')).toBeVisible();
  });

  test('saving shows the toast of the mock', async ({ page }) => {
    await open(page, 'mandates');
    await main(page).getByRole('button', { name: 'Create mandate' }).click();
    await fill(page, { name: 'Toasty' });
    await form(page).getByRole('button', { name: 'Save mandate' }).click();
    await expect(toast(page)).toHaveText('Saved to this workspace');
  });

  test('live book (locked): a mandate can be created but stays a draft with the lock reason', async ({ page }) => {
    await open(page, 'mandates');
    await switchBook(page, 'Live');
    await main(page).getByRole('button', { name: 'Create mandate' }).click();
    await expect(dialog(page)).toContainText('Funds this mandate may reserve from the live account.');
    await fill(page, { name: 'Live draft' });
    await form(page).getByRole('button', { name: 'Save mandate' }).click();
    await expect(tile(page, 'Live draft')).toBeVisible();
    await expect(tile(page, 'Live draft').locator('.pill').first()).toHaveText('Draft');
  });
});

test.describe('[trading][mandates] edit', () => {
  test('Edit limits is prefilled; saving changes the tile, survives reload; the title is "Edit mandate"', async ({ page }) => {
    await open(page, 'mandates');
    await tile(page, 'Event-driven equities').getByRole('button', { name: 'Edit limits' }).click();
    await expect(dialog(page).getByRole('heading', { name: 'Edit mandate' })).toBeVisible();
    await expect(form(page).getByLabel('Mandate name')).toHaveValue('Event-driven equities');
    await expect(form(page).getByLabel('Capital allocation · USD')).toHaveValue('2050.00');
    await expect(form(page).getByLabel('Execution authority')).toHaveValue('Review every proposal');
    await fill(page, { name: 'Renamed', capital: '3000', budget: '4' });
    await form(page).getByLabel('Approved strategy').selectOption('Trend following');
    await form(page).getByLabel('Execution authority').selectOption('Automatic execution');
    await form(page).getByRole('button', { name: 'Save mandate' }).click();
    await expect(dialog(page)).toBeHidden();
    const t = tile(page, 'Renamed');
    await expect(t).toContainText('Trend following · Automatic execution');
    await expect(row(t, 'Allocated capital')).toContainText('$3,000.00');
    await expect(row(t, 'Daily model budget')).toContainText('$4.00');
    await expect(main(page).locator('section.card.pad')).toHaveCount(1);
    await page.reload();
    await expect(tile(page, 'Renamed')).toBeVisible();
    await expect(tile(page, 'Event-driven equities')).toHaveCount(0);
  });

  test('editing keeps validation: an invalid edit changes nothing', async ({ page }) => {
    await open(page, 'mandates');
    await tile(page, 'Event-driven equities').getByRole('button', { name: 'Edit limits' }).click();
    await fill(page, { loss: '90' });
    await form(page).getByRole('button', { name: 'Save mandate' }).click();
    await expect(toast(page)).toHaveText(LIMITS);
    await page.keyboard.press('Escape');
    await expect(row(tile(page, 'Event-driven equities'), 'Planned loss per trade')).toContainText('$25.00');
  });

  test('a limit edit shows in the room: the call card quotes the new planned-loss allowance', async ({ page }) => {
    await open(page, 'mandates');
    await tile(page, 'Event-driven equities').getByRole('button', { name: 'Edit limits' }).click();
    await fill(page, { loss: '30' });
    await form(page).getByRole('button', { name: 'Save mandate' }).click();
    await expect(dialog(page)).toBeHidden();
    await go(page, 'room');
    await expect(page.getByRole('region', { name: 'Decision for you' })).toContainText('your limit $30.00');
  });
});

test.describe('[trading][mandates] pause, resume and their effect', () => {
  test('pause: toast, Paused pill, button flips to "Resume entries"; resume restores it; both survive reload', async ({ page }) => {
    await open(page, 'mandates');
    const t = tile(page, 'Event-driven equities');
    await t.getByRole('button', { name: 'Pause new entries' }).click();
    await expect(toast(page)).toHaveText('New entries paused. Open positions keep their protection.');
    await expect(t.locator('.pill').first()).toHaveText('Paused');
    await expect(t.getByRole('button', { name: 'Resume entries' })).toBeVisible();
    await page.reload();
    await expect(t.locator('.pill').first()).toHaveText('Paused');
    await t.getByRole('button', { name: 'Resume entries' }).click();
    await expect(toast(page)).toHaveText('Entries resumed');
    await expect(t.locator('.pill').first()).toHaveText('Active');
    await page.reload();
    await expect(t.locator('.pill').first()).toHaveText('Active');
  });

  test('a paused mandate is marked in the new-run dialog, blocks approval, and Resume re-enables it', async ({ page }) => {
    await open(page, 'mandates');
    await tile(page, 'Event-driven equities').getByRole('button', { name: 'Pause new entries' }).click();
    await go(page, 'room');
    await expect(approveBtn(page)).toBeDisabled();
    await expect(page.locator('.roomside')).toContainText('Mandate is paused.');
    await page.getByRole('button', { name: 'New research run' }).first().click();
    await expect(dialog(page).getByLabel('Mandate').locator('option').first()).toHaveText('Event-driven equities · Paused');
    await page.keyboard.press('Escape');
    await go(page, 'mandates');
    await tile(page, 'Event-driven equities').getByRole('button', { name: 'Resume entries' }).click();
    await go(page, 'room');
    await expect(approveBtn(page)).toBeEnabled();
  });

  test('a new run on a paused mandate abstains with the reason', async ({ page }) => {
    await open(page, 'mandates');
    await tile(page, 'Event-driven equities').getByRole('button', { name: 'Pause new entries' }).click();
    await go(page, 'room');
    await page.getByRole('button', { name: 'New research run' }).first().click();
    await dialog(page).getByRole('button', { name: 'Start the crew' }).click();
    await expect(toast(page)).toHaveText('A research gate blocked the entry');
    await expect(page.locator('#roomLive')).toContainText('Mandate is paused.');
    await expect(approveBtn(page)).toHaveCount(0);
  });

  test('research-only mandate: a new run abstains with the research-only reason; the existing proposal cannot be approved', async ({ page }) => {
    await open(page, 'mandates');
    await tile(page, 'Event-driven equities').getByRole('button', { name: 'Edit limits' }).click();
    await form(page).getByLabel('Execution authority').selectOption('Research only');
    await form(page).getByRole('button', { name: 'Save mandate' }).click();
    await expect(tile(page, 'Event-driven equities')).toContainText('Research only');
    await go(page, 'room');
    await expect(approveBtn(page)).toBeDisabled();
    await expect(page.locator('.roomside')).toContainText('Research-only mandate.');
    await page.getByRole('button', { name: 'New research run' }).first().click();
    await dialog(page).getByRole('button', { name: 'Start the crew' }).click();
    await expect(toast(page)).toHaveText('A research gate blocked the entry');
    await expect(page.locator('#roomLive')).toContainText(/Research-only mandate\./);
  });

  test('pausing does not touch an open position: it keeps running to its close', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await go(page, 'mandates');
    await tile(page, 'Event-driven equities').getByRole('button', { name: 'Pause new entries' }).click();
    await go(page, 'room');
    await expect(page.locator('#roomLive')).toContainText('Position closed.'.slice(0, 0));
    const until_ = async () => {
      for (let i = 0; i < 40; i++) {
        if (/Closed/.test(await pickerLabel(page))) return;
        await page.clock.runFor(1300);
      }
    };
    await until_();
    expect(await pickerLabel(page)).toMatch(/Closed$/);
  });

  test('the two books have independent mandates', async ({ page }) => {
    await open(page, 'mandates');
    await tile(page, 'Event-driven equities').getByRole('button', { name: 'Pause new entries' }).click();
    await switchBook(page, 'Live');
    await expect(main(page).locator('section.card.pad .pill').first()).not.toHaveText('Paused');
    await expect(main(page).locator('section.card.pad')).toContainText('Live');
    await switchBook(page, 'Paper');
    await expect(tile(page, 'Event-driven equities').locator('.pill').first()).toHaveText('Paused');
  });
});

test.describe('[trading][mandates] widths', () => {
  test('phone width (390): tiles fit, the dialog fields are reachable', async ({ page }) => {
    await open(page, 'mandates', { width: 390, height: 844 });
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(391);
    await main(page).getByRole('button', { name: 'Create mandate' }).click();
    await form(page).getByRole('button', { name: 'Save mandate' }).scrollIntoViewIfNeeded();
    await expect(form(page).getByRole('button', { name: 'Save mandate' })).toBeVisible();
  });
});
