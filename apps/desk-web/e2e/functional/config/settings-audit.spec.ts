import { expect, test, type Page } from '@playwright/test';
import { downloadText, goto, hash, open, toast } from './helpers';

const f = (page: Page, name: string) => page.locator(`#workspaceForm [name=${name}]`);
const save = (page: Page) => page.getByRole('button', { name: 'Save preferences' }).click();
const auditRows = (page: Page) => page.locator('#main table tbody tr');
const firstTime = async (page: Page) => (await auditRows(page).last().locator('td').first().textContent())!.trim();

test.describe('[settings]', () => {
  test.beforeEach(async ({ page }) => {
    await open(page, 'settings');
    await expect(f(page, 'workspace')).toBeVisible();
  });

  test('defaults and the developer tools card', async ({ page }) => {
    await expect(f(page, 'workspace')).toHaveValue('Ennead workspace');
    await expect(f(page, 'tz')).toHaveValue('America/New_York');
    await expect(f(page, 'tz').locator('option')).toHaveText(['UTC', 'America/New_York', 'Europe/London', 'Asia/Kolkata']);
    await expect(f(page, 'density')).toHaveValue('Comfortable');
    await expect(f(page, 'density').locator('option')).toHaveText(['Comfortable', 'Compact']);
    await expect(f(page, 'alerts')).toBeChecked();
    const dev = page.locator('.card', { hasText: 'Developer tools' });
    await expect(dev.locator('.row', { hasText: 'Schema' })).toContainText('Fixture v1');
    await expect(dev.locator('.row', { hasText: 'Data store' })).toContainText('Local PostgreSQL');
    await expect(dev.locator('.row', { hasText: 'Workspace events' })).toContainText('1');
    await expect(dev.getByRole('link', { name: 'Activity log' })).toHaveAttribute('href', '#audit');
    await expect(page.getByRole('button', { name: 'Reset workspace' })).toHaveCount(0);
    await expect(page.locator('#crumb')).toHaveText('Workspace settings');
  });

  test('workspace name: saved, shown in the crumb, kept after a reload; blank is refused', async ({ page }) => {
    await expect(page.locator('#space')).toHaveText('Ennead workspace');
    await f(page, 'workspace').fill('Desk Alpha');
    await save(page);
    await expect(toast(page)).toHaveText('Saved to this workspace');
    await expect(page.locator('#space')).toHaveText('Desk Alpha');
    await expect(f(page, 'workspace')).toHaveValue('Desk Alpha');
    await goto(page, 'desk');
    await expect(page.locator('#space')).toHaveText('Desk Alpha');
    await page.reload();
    await expect(page.locator('#space')).toHaveText('Desk Alpha');
    await goto(page, 'settings');
    await expect(f(page, 'workspace')).toHaveValue('Desk Alpha');
    // empty: the browser stops it; spaces only: the app does
    await f(page, 'workspace').fill('');
    await save(page);
    await expect(f(page, 'workspace')).toHaveJSProperty('validity.valueMissing', true);
    await f(page, 'workspace').fill('   ');
    await save(page);
    await expect(toast(page)).toHaveText('Enter a workspace name.');
    await expect(page.locator('#space')).toHaveText('Desk Alpha');
    // the change is in the activity log
    await goto(page, 'audit');
    await expect(auditRows(page).filter({ hasText: 'Workspace preferences updated' }).first().locator('.pill')).toHaveText('Workspace');
  });

  test('timezone changes the activity log header and its times', async ({ page }) => {
    await goto(page, 'audit');
    await expect(page.locator('#main table thead th').first()).toHaveText('Time · America/New_York');
    await expect(auditRows(page).first().locator('td').first()).toHaveText('Nov 20, 10:10 AM');
    await goto(page, 'settings');
    const cases: [string, string][] = [['UTC', 'Nov 20, 03:10 PM'], ['Europe/London', 'Nov 20, 03:10 PM'], ['Asia/Kolkata', 'Nov 20, 08:40 PM'], ['America/New_York', 'Nov 20, 10:10 AM']];
    for (const [tz, time] of cases) {
      await f(page, 'tz').selectOption(tz);
      await save(page);
      await expect(toast(page)).toHaveText('Saved to this workspace');
      await goto(page, 'audit');
      await expect(page.locator('#main table thead th').first()).toHaveText('Time · ' + tz);
      await expect(auditRows(page).last().locator('td').first()).toHaveText(time);
      await goto(page, 'settings');
      await expect(f(page, 'tz')).toHaveValue(tz);
    }
    await f(page, 'tz').selectOption('Asia/Kolkata');
    await save(page);
    await page.reload();
    await goto(page, 'audit');
    await expect(page.locator('#main table thead th').first()).toHaveText('Time · Asia/Kolkata');
  });

  test('density: Compact tightens the table rows everywhere and survives a reload; Comfortable restores', async ({ page }) => {
    const pad = async () => {
      await goto(page, 'audit');
      return page.locator('#main td').first().evaluate((el) => getComputedStyle(el).paddingTop);
    };
    const before = await pad();
    await expect(page.locator('body')).not.toHaveClass(/compact/);
    await goto(page, 'settings');
    await f(page, 'density').selectOption('Compact');
    await save(page);
    await expect(toast(page)).toHaveText('Saved to this workspace');
    await expect(page.locator('body')).toHaveClass(/compact/);
    expect(await pad()).toBe('6px');
    expect(parseFloat(before)).toBeGreaterThan(6);
    await page.reload();
    await expect(page.locator('body')).toHaveClass(/compact/);
    await goto(page, 'settings');
    await expect(f(page, 'density')).toHaveValue('Compact');
    await f(page, 'density').selectOption('Comfortable');
    await save(page);
    await expect(page.locator('body')).not.toHaveClass(/compact/);
    expect(await pad()).toBe(before);
  });

  test('exposure alerts: the setting is saved, and the Desk queue lists a part-filled position either way (v8)', async ({ page }) => {
    test.setTimeout(75_000);
    await goto(page, 'room');
    await page.getByRole('button', { name: /^Approve paper order/ }).click();
    // pause the playback the moment the run reports a partial fill
    await page.waitForFunction(
      () => {
        const run = (document.querySelector('#main select') as HTMLSelectElement | null)?.selectedOptions[0]?.textContent ?? '';
        if (/Partial fill/.test(run)) {
          (document.querySelector('#tplay') as HTMLButtonElement | null)?.click();
          return true;
        }
        return false;
      },
      null,
      { polling: 'raf', timeout: 30_000 },
    );
    await goto(page, 'desk');
    // v8: the Desk is the "Needs you" queue; the part-filled position is one of its cards (getAttention `unprotected`)
    const attn = page.locator('#main section.card', { has: page.locator('.listrow', { hasText: 'confirmed protected' }) });
    await expect(attn).toContainText('16 KITE held · 0 confirmed protected');
    await expect(attn).toContainText('The stop order is waiting on the gateway.');
    await expect(attn.getByRole('button', { name: 'Open the trade' })).toBeVisible();
    await goto(page, 'settings');
    await f(page, 'alerts').uncheck();
    await save(page);
    await expect(toast(page)).toHaveText('Saved to this workspace');
    // v8 stores the preference (docs/design/ennead-v8-reference.html: `S.alert` is saved by workspaceForm, line 1183,
    // and read only by the settings form, line 898): the Desk queue no longer hides an unprotected position
    await goto(page, 'desk');
    await expect(attn).toBeVisible();
    await page.reload();
    await expect(attn).toBeVisible();
    await goto(page, 'settings');
    await expect(f(page, 'alerts')).not.toBeChecked();
    await f(page, 'alerts').check();
    await save(page);
    await goto(page, 'desk');
    await expect(attn).toBeVisible();
  });

  test('Export activity downloads the log as JSON', async ({ page }) => {
    const { name, text } = await downloadText(page, () => page.getByRole('button', { name: 'Export activity' }).click());
    expect(name).toBe('ennead-activity.json');
    expect(JSON.parse(text)).toBeTruthy();
    expect(text).toContain('R-1042 · KITE proposal ready for review');
  });

  test('keyboard: Enter in the name field saves; the theme choice made in the top bar is kept by Save preferences', async ({ page }) => {
    await page.getByRole('button', { name: 'Switch to dark theme' }).click();
    await f(page, 'workspace').fill('Keyboard desk');
    await f(page, 'workspace').press('Enter');
    await expect(toast(page)).toHaveText('Saved to this workspace');
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
    await page.reload();
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
    await expect(page.locator('#space')).toHaveText('Keyboard desk');
  });

  test('phone width: the two cards stack and the form saves', async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 800 });
    await page.reload();
    await f(page, 'workspace').fill('Phone desk');
    await save(page);
    await expect(toast(page)).toHaveText('Saved to this workspace');
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    expect(overflow).toBeLessThanOrEqual(1);
  });
});

test.describe('[audit]', () => {
  test('the seeded log, its header and the export action', async ({ page }) => {
    await open(page, 'audit');
    await expect(page.locator('#main h1')).toHaveText('Activity log');
    await expect(page.locator('#main table thead th')).toHaveText(['Time · America/New_York', 'Category', 'Event']);
    await expect(auditRows(page)).toHaveCount(1);
    await expect(auditRows(page).first().locator('td')).toHaveText(['Nov 20, 10:10 AM', 'Research', 'R-1042 · KITE proposal ready for review']);
    await expect(page.getByRole('button', { name: 'Export JSON' })).toBeVisible();
  });

  test('actions taken on other screens appear, newest first, with their category pills; Export JSON has them', async ({ page }) => {
    test.setTimeout(60_000);
    // Provider
    await open(page, 'providers');
    await page.locator('.tiles section', { hasText: 'Groq fixture' }).getByRole('button', { name: 'Check fixture' }).click();
    await expect(toast(page)).toHaveText('Fixture configuration check passed');
    // Broker
    await goto(page, 'brokers');
    await page.locator('.tiles section', { hasText: 'Robinhood MCP' }).getByRole('button', { name: 'Configure integration' }).click();
    await page.locator('#brokerForm [name=alias]').fill('Audit RH');
    await page.locator('#brokerForm').getByRole('button', { name: 'Save integration draft' }).click();
    await expect(toast(page)).toHaveText('Saved to this workspace');
    // Research (lab)
    await goto(page, 'lab');
    await page.getByRole('button', { name: 'Run fixture comparison' }).click();
    await expect(page.locator('#main table tbody tr')).toHaveCount(3);
    // Harness (routing preset)
    await goto(page, 'models');
    await page.getByRole('button', { name: /^Frugal/ }).click();
    await expect(page.locator('.sumbar .pill', { hasText: 'staged changes' })).toBeVisible();
    // Risk (pause entries)
    await goto(page, 'guard');
    await page.getByRole('button', { name: 'Pause all entries' }).click();
    await expect(page.getByRole('button', { name: 'Resume entries' })).toBeVisible();
    // Execution (decline)
    await goto(page, 'room');
    await page.getByRole('button', { name: /^Decline/ }).click();
    await expect(toast(page)).toHaveText('Declined · no order was sent');

    await goto(page, 'audit');
    const expected: [string, string][] = [
      ['Groq fixture · Passed offline configuration check', 'Provider'],
      ['Robinhood MCP · Setup draft saved', 'Broker'],
      ['Completed fixture comparison · Earnings session', 'Research'],
      ['Staged routing preset Frugal', 'Harness'],
      ['Paused all new entries', 'Risk'],
      ['R-1042 · Proposal declined', 'Execution'],
    ];
    for (const [msg, cat] of expected) {
      const row = auditRows(page).filter({ hasText: msg }).first();
      await expect(row, msg).toBeVisible();
      await expect(row.locator('.pill'), msg).toHaveText(cat);
    }
    // newest first: the decline is above the provider
    const texts = await auditRows(page).locator('td:nth-child(3)').allTextContents();
    expect(texts.findIndex((t) => t.includes('Proposal declined'))).toBeLessThan(texts.findIndex((t) => t.includes('Groq fixture')));
    expect(texts[texts.length - 1]).toContain('KITE proposal ready for review');
    // export contains all of them
    const { name, text } = await downloadText(page, () => page.getByRole('button', { name: 'Export JSON' }).click());
    expect(name).toBe('ennead-activity.json');
    JSON.parse(text);
    for (const [msg] of expected) expect(text, msg).toContain(msg);
    expect(text).toContain('KITE proposal ready for review');
    // the settings screen counts the events
    await goto(page, 'settings');
    const n = texts.length;
    await expect(page.locator('.row', { hasText: 'Workspace events' })).toContainText(String(n));
  });

  test('both books: live-book actions are logged with the live label', async ({ page }) => {
    await open(page, 'guard');
    await page.getByRole('group', { name: 'Environment' }).getByRole('button', { name: 'Live' }).click();
    await expect(page.getByRole('group', { name: 'Environment' }).getByRole('button', { name: 'Live' })).toHaveAttribute('aria-pressed', 'true');
    await page.getByRole('button', { name: 'Pause all entries' }).click();
    await expect(page.getByRole('button', { name: 'Resume entries' })).toBeVisible();
    await goto(page, 'audit');
    await expect(auditRows(page).filter({ hasText: 'Paused all new entries' }).first().locator('td').nth(2)).toContainText(/Live/);
  });

  test('phone width: the table fits the screen', async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 800 });
    await open(page, 'audit');
    await expect(auditRows(page).first()).toBeVisible();
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    expect(overflow).toBeLessThanOrEqual(1);
    await expect(page.getByRole('button', { name: 'Export JSON' })).toBeVisible();
  });
});
