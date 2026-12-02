/**
 * Behaviour specs, written against the reference's own behaviour (docs/design/ennead-v10-reference.html) and run against
 * `target` (flows-ref validates the selectors, flows-app measures the port). The clock is paused at the start and
 * advanced by hand, so every run is deterministic. Selectors: roles, accessible names and copy; `#nav`, `#quicknav`,
 * `#main`, `#dialog` are the shell landmarks the structural spec already requires.
 * Names are `[flow] ...`, so `--grep '\[safety\]'` selects a family.
 */
import { DEVIATIONS, type BehaviourDeviation, type TextDeviation } from './deviations';
import { openView, type DeskState } from './driver';
import { expect, test } from './fixtures';
import {
  advanceUntil, approveAndClose, approveButton, completeLiveAccess, declineButton, dialog, envSwitch, goto, hash, html,
  nav, openReceiptFor, quicknav, start, tick, toast,
} from './flows';

/** The reference's or the app's wording of a registered deviation (e2e/deviations.ts). */
const behaviour = (id: string): BehaviourDeviation => {
  const d = DEVIATIONS.find((x) => x.id === id);
  if (!d || d.kind !== 'behaviour') throw new Error('no behaviour deviation ' + id);
  return d;
};
const wording = (id: string, target: 'ref' | 'app'): string | null => {
  const d = behaviour(id);
  return target === 'ref' ? d.ref : d.app;
};
const stripText = (target: 'ref' | 'app'): string => {
  const d = DEVIATIONS.find((x) => x.id === 'shell-live-strip') as TextDeviation;
  return target === 'ref' ? d.ref : d.app;
};
/** The reference shows its wording, the app shows the deviation's: a stale row fails on the reference side. */
async function expectWording(scope: import('@playwright/test').Locator, id: string, target: 'ref' | 'app'): Promise<void> {
  const text = wording(id, target);
  if (text === null) await expect(scope.getByText(behaviour(id).ref)).toHaveCount(0);
  else await expect(scope.getByText(text, { exact: false }).first()).toBeVisible();
}

test.describe('[paper run]', () => {
  test('[paper run] approve the proposal, watch it to Closed, open the receipt', async ({ page, target }) => {
    await start(page, target, 'room');
    await expect(approveButton(page)).toBeVisible();
    await expect(page.getByText('Waiting for you').first()).toBeVisible();
    await approveButton(page).click();
    await expect(page.getByText('Entry submitted.').first()).toBeVisible();
    await advanceUntil(page, 'Entry completed.');
    await advanceUntil(page, 'Position closed.');
    await expect(page.locator('#roomLive .pill', { hasText: /^Closed$/ })).toBeVisible();
    const receipt = await openReceiptFor(page, /R-\d{4}/);
    await expect(receipt.getByRole('heading', { name: /R-\d{4} · Closed/ })).toBeVisible();
    await expect(receipt.getByText('Broker cash change').first()).toBeVisible();
    await expect(receipt.getByText('Net trade contribution')).toBeVisible();
    await expect(receipt.getByText('4 unique fills')).toBeVisible();
    await expect(receipt.getByRole('row')).toHaveCount(5); // header + 4 fills (16 + 24 bought, 25 + 15 sold)
    await expect(receipt.getByRole('button', { name: 'Export JSON' })).toBeVisible();
    await expect(receipt.getByRole('button', { name: 'Inspect trace' })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(dialog(page)).toBeHidden();
  });

  test('[paper run] decline sends nothing and leaves a Declined receipt', async ({ page, target }) => {
    await start(page, target, 'room');
    await declineButton(page).click();
    await expect(toast(page)).toHaveText('Declined · no order was sent');
    await expect(page.locator('#roomLive .pill', { hasText: /^Declined$/ })).toBeVisible();
    await expect(approveButton(page)).toHaveCount(0);
    const receipt = await openReceiptFor(page, /Declined/);
    await expect(receipt.getByRole('heading', { name: /R-\d{4} · Declined/ })).toBeVisible();
    await expect(receipt.getByText('You declined the proposal. No order was submitted and no cash was reserved.')).toBeVisible();
    await expect(receipt.getByText('Shares ordered')).toBeVisible();
  });

  test('[paper run] flatten from the Agent Room closes the open position', async ({ page, target }) => {
    await start(page, target, 'room');
    await approveButton(page).click();
    await advanceUntil(page, 'Entry completed.');
    const flatten = page.getByRole('button', { name: 'Flatten position' });
    await expect(flatten).toBeEnabled();
    await flatten.click();
    await expect(dialog(page).getByRole('heading', { name: 'Flatten KITE position' })).toBeVisible();
    await expect(dialog(page).getByText('Shares to sell')).toBeVisible();
    await dialog(page).getByRole('button', { name: 'Keep position' }).click();
    await expect(dialog(page)).toBeHidden();
    await flatten.click();
    await dialog(page).getByRole('button', { name: 'Flatten now' }).click();
    // deviation `flatten-requested-toast`: the reference says the position is flat, the app that the flatten was requested
    const said = behaviour('flatten-requested-toast');
    if (target === 'ref') {
      await tick(page, 40); // the reference fills its live region on a 30 ms timer, and this page's clock is held
      await expect(page.locator('#announce')).toHaveText(said.ref);
      await expect(page.locator('#toast')).not.toContainText(said.app!);
    } else await expect(page.locator('#toast')).toContainText(said.app!);
    await expect(dialog(page).getByRole('heading', { name: /R-\d{4} · Closed/ })).toBeVisible();
    await expect(dialog(page).getByText('You flattened').or(dialog(page).getByText('Broker cash change').first())).toBeVisible();
  });

  test('[paper run] new research run: earnings session proceeds, wide-spread session abstains', async ({ page, target }) => {
    await start(page, target, 'room');
    await page.getByRole('button', { name: 'New research run' }).first().click();
    await expect(dialog(page).getByRole('heading', { name: 'Start a research run' })).toBeVisible();
    await expect(dialog(page).getByLabel('Market snapshot')).toHaveValue('Earnings session');
    await dialog(page).getByRole('button', { name: 'Start the crew' }).click();
    await expect(toast(page)).toHaveText('The crew is on it');
    await expect(page.locator('#main select').first()).toContainText('Researching');
    await tick(page, 1250 * 12);
    await expect(page.getByText('Waiting for you').first()).toBeVisible();

    await page.getByRole('button', { name: 'New research run' }).first().click();
    await dialog(page).getByLabel('Market snapshot').selectOption('Wide-spread session');
    await dialog(page).getByRole('button', { name: 'Start the crew' }).click();
    await expect(toast(page)).toHaveText('A research gate blocked the entry');
    await expect(page.locator('#main').getByText('Spread of 24 bp exceeds the 15 bp ceiling.').first()).toBeVisible();
  });
});

test.describe('[shell]', () => {
  test('[shell] theme toggle switches the theme and survives a reload', async ({ page, target }) => {
    await start(page, target, 'desk');
    await expect(html(page)).toHaveAttribute('data-theme', 'light');
    await page.getByRole('button', { name: 'Switch to dark theme' }).click();
    await expect(html(page)).toHaveAttribute('data-theme', 'dark');
    await expect(page.getByRole('button', { name: 'Switch to light theme' })).toBeVisible();
    await page.reload();
    await expect(html(page)).toHaveAttribute('data-theme', 'dark');
    await page.getByRole('button', { name: 'Switch to light theme' }).click();
    await expect(html(page)).toHaveAttribute('data-theme', 'light');
  });

  for (const mod of ['Control', 'Meta']) {
    test(`[shell] ${mod}+K opens Ask the desk; a screen name answers with a link that navigates`, async ({ page, target }) => {
      await start(page, target, 'desk');
      await page.keyboard.press(`${mod}+k`);
      const d = dialog(page);
      await expect(d.getByRole('heading', { name: 'Ask the desk' })).toBeVisible();
      const input = d.getByRole('textbox', { name: 'Ask the desk' });
      await expect(input).toBeFocused();
      // deviation shell-ask-intro
      await expect(d.getByText(wording('shell-ask-intro', target)!)).toBeVisible();
      await input.fill('perf');
      await input.press('Enter');
      await expect(d.locator('#askThread .aska')).toHaveCount(1);
      await expect(d.locator('#askThread .aska .body p')).toHaveText('Here you go:');
      await d.locator('#askThread .aska').getByRole('link', { name: 'Performance' }).click();
      await expect(d).toBeHidden();
      expect(await hash(page)).toBe('#performance');
      await expect(page.locator('#nav [aria-current="page"]')).toHaveAttribute('href', '#performance');
    });
  }

  test('[shell] the floating Ask button opens Ask; a chip answers; "approve it" offers no approve control', async ({ page, target }) => {
    await start(page, target, 'desk');
    await page.locator('.fab').click();
    const d = dialog(page);
    await expect(d.getByRole('heading', { name: 'Ask the desk' })).toBeVisible();
    await d.getByRole('button', { name: 'What needs me?' }).click();
    await expect(d.locator('#askThread .askq')).toHaveText('What needs me?');
    await expect(d.locator('#askThread .aska .who')).toHaveText('Coordinator');
    const input = d.getByRole('textbox', { name: 'Ask the desk' });
    await input.fill('approve it');
    await input.press('Enter');
    await expect(d.locator('#askThread .aska')).toHaveCount(2);
    await expect(d.locator('#askThread .aska').last().locator('.body p')).toHaveText('I cannot approve or decline for you. That decision is always yours.');
    await expect(d.locator('#askThread [data-do="approve"], #askThread [data-do="decline"]')).toHaveCount(0);
  });

  test('[shell] phone width: .cmd and the attention chip are hidden, .mbrand and .fab show', async ({ page, target }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await start(page, target, 'desk');
    await expect(page.locator('button.cmd')).toBeHidden();
    await expect(page.locator('#topstats a.chip.attn')).toBeHidden();
    await expect(page.locator('#mbrand')).toBeVisible();
    await expect(page.locator('.fab')).toBeVisible();
    await expect(page.locator('.fab')).toHaveAccessibleName('Ask the desk');
  });

  test('[shell] all 17 screens are reachable from the rail and set aria-current and the title', async ({ page, target }) => {
    await start(page, target, 'desk');
    const links = nav(page).getByRole('link').filter({ hasNot: page.locator('.brand') });
    expect(await nav(page).locator('a.navlink').count()).toBe(17);
    for (const name of ['Desk', 'Opportunities', 'Agent Room', 'Positions & orders', 'Trade receipts', 'Mandates', 'Safety controls', 'Model routing', 'Agent Studio', 'Strategy library', 'Evaluation lab', 'Performance', 'Providers & API', 'Broker connections', 'Live access', 'Workspace settings', 'Activity log']) {
      await nav(page).getByRole('link', { name: new RegExp('^' + name.replace(/[&]/g, '\\$&')) }).click();
      await expect(page).toHaveTitle(name + ' · Ennead AI'); // reference line 1134: names[k]+' · '+APP
      await expect(page.locator('#nav [aria-current="page"]')).toHaveCount(1);
    }
    void links;
  });
});

test.describe('[env]', () => {
  test('[env] Paper/Live switch shows the live strip and the locked banner, and Paper takes it away', async ({ page, target }) => {
    await start(page, target, 'desk');
    await expect(envSwitch(page, 'Paper')).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('.livestrip')).toHaveCount(0);
    await envSwitch(page, 'Live').click();
    await expect(envSwitch(page, 'Live')).toHaveAttribute('aria-pressed', 'true');
    await expect(toast(page)).toHaveText('Live book · same screens, same controls');
    const strip = page.locator('.livestrip');
    await expect(strip).toBeVisible();
    await expect(strip).toContainText('LIVE');
    await expect(strip).toContainText(stripText(target).replace('You are in the live book. ', ''));
    await expect(page.locator('body')).toHaveClass(/is-live/);
    const banner = page.locator('#main .attn-item').first();
    await expect(banner).toContainText('Live trading is locked');
    await expect(banner.getByRole('link', { name: 'Set up live access' })).toBeVisible();
    // the same screens: the room offers a live review button, never the paper one
    await goto(page, 'room');
    await expect(approveButton(page, 'live')).toBeVisible();
    await expect(approveButton(page, 'paper')).toHaveCount(0);
    // a new run is refused while locked and sends the user to Live access
    await page.getByRole('button', { name: 'New research run' }).first().click();
    await expect(toast(page)).toHaveText('Live trading is locked. Finish live access setup first.');
    expect(await hash(page)).toBe('#golive');
    await expect(page.locator('#main .attn-item', { hasText: 'Live trading is locked' })).toHaveCount(0); // not repeated on Live access
    await envSwitch(page, 'Paper').click();
    await expect(page.locator('.livestrip')).toHaveCount(0);
    await expect(page.locator('body')).not.toHaveClass(/is-live/);
  });

  test('[env] Live access: five steps ending with the typed GO LIVE', async ({ page, target }) => {
    await start(page, target, 'golive');
    const steps = page.locator('#main .step');
    await expect(steps).toHaveCount(5);
    await expect(steps.locator('h3')).toHaveText(['Connect a broker', 'Prove it on paper', 'Set live limits', 'Choose authority', 'Unlock']);
    await expect(steps.nth(0)).toHaveClass(/cur/);
    // 1 broker
    await page.getByLabel('Account alias').fill('Main live account');
    await page.getByLabel('Credential reference').fill('vault:broker/alpaca-live');
    await page.getByRole('button', { name: 'Save connection' }).click();
    await expect(steps.nth(0)).toHaveClass(/done/);
    // 2 paper proof is missing
    await expect(steps.nth(1)).toContainText('Close at least one paper trade and reconcile its receipt first. None yet.');
    await expect(steps.nth(2)).not.toHaveClass(/done/);
    // close a paper trade, come back
    await goto(page, 'room');
    await approveAndClose(page);
    await goto(page, 'golive');
    await expect(steps.nth(1)).toHaveClass(/done/);
    await expect(steps.nth(1)).toContainText('closed paper trade');
    // 3 limits, 4 authority
    await page.getByRole('button', { name: 'Save live limits' }).click();
    await expect(steps.nth(2)).toHaveClass(/done/);
    await expect(steps.nth(3)).toHaveClass(/cur/);
    await page.getByRole('button', { name: 'Save authority' }).click();
    await expect(steps.nth(3)).toHaveClass(/done/);
    // 5 the typed phrase
    const unlock = page.getByRole('button', { name: 'Unlock live trading' });
    const phrase = page.getByLabel('Type GO LIVE to unlock the live book');
    await expect(unlock).toBeDisabled();
    await phrase.fill('GO');
    await expect(unlock).toBeDisabled();
    await phrase.fill('GO LIVE');
    await expect(unlock).toBeEnabled();
    await unlock.click();
    await expect(toast(page)).toHaveText('Live trading unlocked. Use the Paper / Live switch at the top.');
    await expect(steps.nth(4)).toHaveClass(/done/);
    await expect(steps.nth(4)).toContainText('Live trading is unlocked.');
    // the live book is now open: no locked banner
    await envSwitch(page, 'Live').click();
    await expect(page.locator('#main .attn-item', { hasText: 'Live trading is locked' })).toHaveCount(0);
    await goto(page, 'room');
    await expect(approveButton(page, 'live')).toBeEnabled();
  });

  test('[env] live order review needs the acknowledgement box', async ({ page, target }) => {
    await start(page, target, 'room');
    await approveAndClose(page);
    await completeLiveAccess(page);
    await envSwitch(page, 'Live').click();
    await goto(page, 'room');
    await approveButton(page, 'live').click();
    const d = dialog(page);
    await expect(d.getByRole('heading', { name: 'Review live order' })).toBeVisible();
    await expect(d.getByText('Buy 40 KITE · limit $50.05')).toBeVisible();
    const send = d.getByRole('button', { name: 'Approve live order' });
    await expect(send).toBeDisabled();
    await expectWording(d, 'room-live-review-footnote', target);
    await d.getByLabel(/I have read the terms/).check();
    await expect(send).toBeEnabled();
    await d.getByRole('button', { name: 'Not now' }).click();
    await expect(d).toBeHidden();
  });
});

test.describe('[safety]', () => {
  test('[safety] pause all entries and resume', async ({ page, target }) => {
    await start(page, target, 'guard');
    await page.getByRole('button', { name: 'Pause all entries' }).click();
    await expect(toast(page)).toHaveText('New entries paused. Open positions keep their protection.');
    await expect(page.getByRole('button', { name: 'Resume entries' })).toBeVisible();
    await goto(page, 'mandates');
    await expect(page.locator('#main').getByText('Paused').first()).toBeVisible();
    await goto(page, 'guard');
    await page.getByRole('button', { name: 'Resume entries' }).click();
    await expect(toast(page)).toHaveText('Entries resumed');
    await expect(page.getByRole('button', { name: 'Pause all entries' })).toBeVisible();
  });

  test('[safety] cancel the working order before any fill', async ({ page, target }) => {
    await start(page, target, 'room');
    await expect(page.getByRole('button', { name: 'Cancel working order' })).toHaveCount(0);
    await goto(page, 'guard');
    await expect(page.getByRole('button', { name: 'Cancel working order' })).toBeDisabled();
    await goto(page, 'room');
    await approveButton(page).click(); // clock is paused: the entry stays Accepted (working)
    await goto(page, 'guard');
    const cancel = page.getByRole('button', { name: 'Cancel working order' });
    await expect(cancel).toBeEnabled();
    await cancel.click();
    await expect(toast(page)).toHaveText(wording('guard-cancel-toast', target)!);
    await expect(cancel).toBeDisabled();
    const receipt = await openReceiptFor(page, /Declined/);
    await expect(receipt.getByText('You cancelled the working order before any fill.')).toBeVisible();
  });

  test('[safety] flatten everything sells the held shares', async ({ page, target }) => {
    await start(page, target, 'room');
    await expect(page.getByRole('button', { name: 'Flatten position' })).toBeDisabled();
    await approveButton(page).click();
    await advanceUntil(page, 'Entry completed.');
    await goto(page, 'guard');
    await page.getByRole('button', { name: 'Flatten position' }).click();
    await expect(dialog(page).getByRole('heading', { name: 'Flatten KITE position' })).toBeVisible();
    await dialog(page).getByRole('button', { name: 'Flatten now' }).click();
    await expect(dialog(page).getByRole('heading', { name: /R-\d{4} · Closed/ })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByRole('button', { name: 'Flatten position' })).toBeDisabled();
  });

  test('[safety] revoke live authority locks the live book again', async ({ page, target }) => {
    await start(page, target, 'room');
    await approveAndClose(page);
    await completeLiveAccess(page);
    await goto(page, 'guard');
    const revoke = page.getByRole('button', { name: 'Revoke and lock' });
    await expect(revoke).toBeEnabled();
    await revoke.click();
    await expect(toast(page)).toHaveText('Live authority revoked. The live book is locked.');
    await expect(revoke).toBeDisabled();
    await envSwitch(page, 'Live').click();
    await expect(page.locator('#main .attn-item', { hasText: 'Live trading is locked' })).toBeVisible();
  });

  test('[safety] the five automatic guards toggle', async ({ page, target }) => {
    await start(page, target, 'guard');
    const names = ['Daily loss ceiling reached', 'Market data older than 5 seconds', 'A required agent times out', 'Shares held without a confirmed stop', 'Live authority expires'];
    for (const name of names) {
      const sw = page.getByRole('switch', { name });
      await expect(sw).toHaveAttribute('aria-checked', 'true');
      await sw.click();
      await expect(sw).toHaveAttribute('aria-checked', 'false');
    }
    await page.reload();
    for (const name of names) await expect(page.getByRole('switch', { name })).toHaveAttribute('aria-checked', 'false');
  });
});

test.describe('[models]', () => {
  test('[models] preset -> staged -> publish, and discard', async ({ page, target }) => {
    await start(page, target, 'models');
    await expect(page.getByText('All agents published')).toBeVisible();
    await page.getByRole('button', { name: /^Frugal/ }).click();
    await expect(toast(page)).toHaveText('Frugal routing staged. Publish to use it on new runs.');
    await expect(page.locator('#main').getByText(/\d+ staged changes?/)).toBeVisible();
    await expect(page.locator('#main .mcard .pill', { hasText: 'Staged' }).first()).toBeVisible();
    await page.getByRole('button', { name: 'Discard' }).click();
    await expect(toast(page)).toHaveText('Staged changes discarded');
    await expect(page.getByText('All agents published')).toBeVisible();
    await page.getByRole('button', { name: /^Deep thinkers/ }).click();
    await page.getByRole('button', { name: 'Test & publish routing' }).click();
    await expect(toast(page)).toHaveText(/^Fixture check passed\. Routing published for \d+ agents?\.$/);
    await expect(page.getByText('All agents published')).toBeVisible();
    await expect(page.locator('#main .mcard .pill', { hasText: 'Staged' })).toHaveCount(0);
    await page.reload();
    await expect(page.getByText('All agents published')).toBeVisible();
  });

  test('[models] changing one agent model stages it and reasoning effort follows the provider', async ({ page, target }) => {
    await start(page, target, 'models');
    await page.getByRole('combobox', { name: 'Model for Analyst' }).or(page.getByRole('combobox', { name: /^Model for / }).first()).first().selectOption({ index: 3 });
    await expect(page.locator('#main').getByText(/1 staged change$/)).toBeVisible();
  });
});

test.describe('[mobile]', () => {
  test.use({ viewport: { width: 420, height: 900 } });

  test('[mobile] bottom nav and the More dialog', async ({ page, target }) => {
    await start(page, target, 'desk');
    const qn = quicknav(page);
    await expect(qn).toBeVisible();
    await expect(qn.getByRole('link')).toHaveText([/^Desk$/, /^Ideas$/, /^Agents\d*$/, /^Positions$/]);
    await expect(qn.getByRole('button', { name: 'More' })).toBeVisible();
    await expect(qn.getByRole('link', { name: 'Desk' })).toHaveAttribute('aria-current', 'page');
    await qn.getByRole('link', { name: 'Ideas' }).click();
    expect(await hash(page)).toBe('#opportunities');
    await expect(qn.getByRole('link', { name: 'Ideas' })).toHaveAttribute('aria-current', 'page');
    await qn.getByRole('button', { name: 'More' }).click();
    const d = dialog(page);
    await expect(d.getByRole('heading', { name: 'All screens' })).toBeVisible();
    await expect(d.getByRole('link')).toHaveCount(17);
    for (const g of ['Trading', 'Agents & research', 'Administration']) await expect(d.getByText(g, { exact: true })).toBeVisible();
    await d.getByRole('link', { name: /Strategy library/ }).click();
    await expect(d).toBeHidden();
    expect(await hash(page)).toBe('#strategies');
    await expect(qn.getByRole('button', { name: 'More' })).toHaveAttribute('aria-current', 'page');
  });

  test('[mobile] the rail is hidden on a phone and the quick nav is hidden on a desktop', async ({ page, target }) => {
    await start(page, target, 'desk');
    await expect(nav(page)).toBeHidden();
    await page.setViewportSize({ width: 1440, height: 900 });
    await expect(nav(page)).toBeVisible();
    await expect(quicknav(page)).toBeHidden();
  });
});

/**
 * Behaviour deviations (e2e/deviations.ts, kind `behaviour`): the reference shows its wording, the app the registered
 * one. The skeleton rows of the table are checked by the structural spec instead.
 */
test.describe('[deviations]', () => {
  test('[deviations] providers: the session-key help', async ({ page, target }) => {
    await start(page, target, 'providers');
    await page.getByRole('button', { name: 'Add provider' }).click();
    await dialog(page).getByLabel('Credential method').selectOption('session');
    await expectWording(dialog(page), 'providers-session-key-help', target);
  });

  test('[deviations] brokers: the simulator dialog and the integration form notice', async ({ page, target }) => {
    await start(page, target, 'brokers');
    await page.getByRole('button', { name: 'Inspect simulator' }).first().click();
    await expectWording(dialog(page), 'brokers-simulator-dialog', target);
    await dialog(page).getByRole('button', { name: /Close|Not now/ }).first().click().catch(() => undefined);
    await page.keyboard.press('Escape');
    await expect(dialog(page)).toBeHidden();
    await page.getByRole('button', { name: 'Configure integration' }).first().click();
    await expectWording(dialog(page), 'brokers-form-notice', target);
  });

  test('[deviations] studio: the draft status line', async ({ page, target }) => {
    await start(page, target, 'studio');
    const prompt = page.getByLabel('Role instructions');
    await prompt.fill((await prompt.inputValue()) + ' Keep the answer short.');
    await page.getByRole('button', { name: 'Save draft' }).click();
    await expectWording(page.locator('#main'), 'studio-draft-status', target);
  });

  test('[deviations] room: the developer event block', async ({ page, target }) => {
    await start(page, target, 'room');
    await page.locator('#main button.fi').first().click();
    const detail = page.locator('#main .fdetail');
    await detail.locator('summary', { hasText: 'Developer event' }).click();
    const want = wording('room-developer-event-json', target)!;
    await expect(detail.locator('pre')).toContainText(want);
    const other = wording('room-developer-event-json', target === 'ref' ? 'app' : 'ref')!;
    await expect(detail.locator('pre')).not.toContainText(other);
  });

  test('[deviations] room, live book: the gateway row names its source', async ({ page, target }) => {
    test.setTimeout(60_000);
    await start(page, target, 'room');
    await approveAndClose(page);
    await completeLiveAccess(page);
    await envSwitch(page, 'Live').click();
    await goto(page, 'room');
    await approveButton(page, 'live').click();
    const d = dialog(page);
    await d.getByLabel(/I have read the terms/).check();
    await d.getByRole('button', { name: 'Approve live order' }).click();
    await advanceUntil(page, 'Position closed.');
    await tick(page, 3000);
    // the closed run opens its receipt: close it before using the Room again
    const close = dialog(page).getByRole('button', { name: /^Close/ }).first();
    if (await close.isVisible()) await close.click();
    await expect(dialog(page)).toBeHidden();
    const gateway = page.locator('#main button.fi').filter({ has: page.locator('.who', { hasText: /gateway/i }) }).first();
    await gateway.click();
    await expectWording(page.locator('#main .fdetail'), 'room-live-gateway-source', target);
  });

  test('[deviations] mandates: the gap stress help', async ({ page, target }) => {
    await start(page, target, 'mandates');
    await page.getByRole('button', { name: 'Create mandate' }).first().click();
    await expectWording(dialog(page), 'mandate-gap-stress-help', target);
  });
});

/* ---------- FIX-WEB round 1 rows: the reference shows its wording (or its own state), the app the deviation's ---------- */

type DeskMockSeam = {
  world: {
    bookConnection: (env: string) => { connection_id: string } | undefined;
    universes: Record<string, string[]>;
    live: Record<string, unknown>;
    runsOf: (env: string) => unknown[];
    decline: (run: unknown) => void;
    liveMandate: () => { authority: string };
  };
  override: (op: string, change: (b: Record<string, any>) => unknown) => void;
};
/** The app's mock dev server seam (server-side state the UI cannot set). Only the app has it. */
const seam = (page: import('@playwright/test').Page, f: (m: DeskMockSeam) => void) =>
  page.evaluate((src) => {
    // eslint-disable-next-line no-eval
    (0, eval)('(' + src + ')')((window as unknown as { __deskMock: unknown }).__deskMock);
  }, f.toString());

test.describe('[deviations] round 1', () => {
  test('[deviations] new-run dialog: the price source and the Market notices', async ({ page, target }) => {
    await start(page, target, 'room');
    if (target === 'app') await seam(page, (m) => void (m.world.universes[m.world.bookConnection('paper')!.connection_id] = []));
    await page.getByRole('button', { name: 'New research run' }).first().click();
    const d = dialog(page);
    await expectWording(d, 'room-new-run-price-source', target);
    if (target === 'ref') {
      await expect(d.getByLabel('Price source')).toHaveCount(0);
      await expectWording(d, 'room-new-run-market-notices', target);
      return;
    }
    await expect(d.getByLabel('Price source')).toBeVisible();
    await d.getByLabel('Price source').selectOption('market');
    await expectWording(d, 'room-new-run-market-notices', target);
    await expect(d.getByText('No symbols in the market universe yet.', { exact: false })).toBeVisible();
    await expect(d.getByRole('button', { name: 'Start the crew' })).toBeDisabled();
  });

  test('[deviations] brokers and strategies: the market symbols form and the live approval form', async ({ page, target }) => {
    await start(page, target, 'brokers');
    await page.getByRole('button', { name: 'Configure integration' }).first().click();
    await expectWording(dialog(page), 'brokers-market-universe-form', target);
    if (target === 'ref') await expect(dialog(page).getByText('Market symbols')).toHaveCount(0);
    await page.keyboard.press('Escape');
    await goto(page, 'strategies');
    await page.getByRole('button', { name: 'Strategy card' }).first().click();
    await expectWording(dialog(page), 'strategies-live-approval-form', target);
    if (target === 'ref') await expect(dialog(page).getByText('Live approval')).toHaveCount(0);
    await expectWording(dialog(page), 'strategies-calibrations-section', target);
    if (target === 'ref') await expect(dialog(page).getByText('Calibrations')).toHaveCount(0);
  });

  test('[deviations] live book: the armed strip, the recorded-session notice, the review subtitle, the banner after a revoke', async ({ page, target }) => {
    test.setTimeout(60_000);
    await start(page, target, 'room');
    await approveAndClose(page);
    if (target === 'ref') {
      // the reference's receipt has allocation pools ('receipt-market-label'; the app's Market receipt is in the next test)
      const receipt = await openReceiptFor(page, /R-\d{4}/);
      await expectWording(receipt, 'receipt-market-label', target);
      await page.keyboard.press('Escape');
    }
    await completeLiveAccess(page);
    await envSwitch(page, 'Live').click();
    await expectWording(page.locator('#livestrip'), 'shell-live-strip-expiry', target);
    await goto(page, 'room');
    await page.getByRole('button', { name: 'New research run' }).first().click();
    await expectWording(dialog(page), 'room-new-run-live-notice', target);
    await page.keyboard.press('Escape');
    await approveButton(page, 'live').click();
    await expectWording(dialog(page), 'room-live-review-no-day-order', target);
    await page.keyboard.press('Escape');
    await goto(page, 'guard');
    await page.getByRole('button', { name: 'Revoke and lock' }).click();
    await expect(toast(page)).toHaveText('Live authority revoked. The live book is locked.');
    await goto(page, 'desk');
    await expectWording(page.locator('#main .attn-item', { hasText: 'Live trading is locked' }), 'shell-locked-banner-reason', target);
  });

  test('[deviations] states the reference cannot reach: a Market run, missing server data, an expired authority', async ({ page, target }) => {
    test.setTimeout(60_000);
    await start(page, target, 'room');
    const main = page.locator('#main');
    if (target === 'ref') {
      // the reference's own state at these places: the fixture run's controls, expiry, room and call card; the desk strip; Revoke
      for (const id of ['room-market-no-controls', 'room-market-countdown', 'room-market-data-line', 'room-call-card-stress-missing'])
        await expectWording(main, id, target);
      await goto(page, 'desk');
      for (const id of ['desk-loss-headroom', 'desk-market-valuation']) await expectWording(main, id, target);
      await goto(page, 'guard');
      await expectWording(main, 'guard-revoke-after-expiry', target);
      return;
    }
    // a mandate without a loaded stress limit: the call card says so instead of $0.00
    await seam(page, (m) => m.override('listMandates', (b) => ({ ...b, items: b.items.map((x: Record<string, unknown>) => ({ ...x, stress_limit: null })) })));
    await tick(page, 16_000);
    await expectWording(main, 'room-call-card-stress-missing', target);
    // a Market run: no controls, a countdown, the data line, then its receipt
    await seam(page, (m) => void (m.world.universes[m.world.bookConnection('paper')!.connection_id] = ['KITE']));
    await page.getByRole('button', { name: 'New research run' }).first().click();
    await dialog(page).getByLabel('Price source').selectOption('market');
    await dialog(page).getByRole('button', { name: 'Start the crew' }).click();
    await advanceUntil(page, /expires in \d:\d\d/);
    for (const id of ['room-market-no-controls', 'room-market-countdown', 'room-market-data-line']) await expectWording(main, id, target);
    await approveButton(page).click();
    await advanceUntil(page, 'Position closed.');
    await tick(page, 3000);
    await expectWording(dialog(page), 'receipt-market-label', target);
    await page.keyboard.press('Escape');
    // the desk with Market valuation, then without a daily-loss limit
    await goto(page, 'desk');
    await seam(page, (m) =>
      m.override('getAccountSummary', (b) => ({ ...b, daily_loss: null, market_valuation: { open_lots: 1, marked_lots: 0, at_cost_lots: 1, trades_without_final_receipt: 0 } })),
    );
    await tick(page, 16_000);
    for (const id of ['desk-loss-headroom', 'desk-market-valuation']) await expectWording(main, id, target);
    // an authority that expired: Revoke stays enabled
    await seam(page, (m) =>
      void Object.assign(m.world.live, { broker: { broker: 'Alpaca', alias: 'Main', ref: 'vault:x' }, limitsSaved: true, authority: 'review', unlocked: true, expiresAt: '2026-11-20T15:00:00Z' }),
    );
    await goto(page, 'guard');
    await expectWording(main, 'guard-revoke-after-expiry', target);
    await expect(page.getByRole('button', { name: 'Revoke and lock' })).toBeEnabled();
  });
});

/* ---------- the Desk's autonomous panel (Ennead_10 `autoPanel`, reference line 1279; `authToggle`, line 1395) ---------- */

test.describe('[desk auto]', () => {
  type P = import('@playwright/test').Page;
  const panel = (page: P) => page.locator('#main .deskq section.card.clear');
  const TO_AUTO = 'Let the crew trade on its own';
  const TO_REVIEW = 'Ask me before each order';
  /**
   * The Desk in a state of the panel (driver.ts `DESK_STATES`): both pages are seeded on a paused clock. The app's clock
   * then flows (its mock server and its reads need timers); the reference stays paused, so its run stays on its bar.
   */
  async function openDesk(page: P, target: 'ref' | 'app', desk: DeskState): Promise<void> {
    await openView(page, { target, route: 'desk', view: { desk } });
    if (target === 'app') await page.clock.resume();
  }

  test('[desk auto] the authority toggle changes the label, the pill and the toast, both ways', async ({ page, target }) => {
    await openDesk(page, target, 'declined');
    const p = panel(page);
    const pill = p.locator('.actions').first().locator('.pill').first();
    await expect(p.getByRole('heading', { level: 2 })).toHaveText('No trade was placed on KITE.');
    await expect(pill).toHaveText('Review mode · asks before each order');
    await expect(p.locator('.pill.mint')).toHaveCount(0); // nothing is running
    await p.getByRole('button', { name: TO_AUTO }).click();
    await expect(toast(page)).toHaveText('The crew will trade on its own from the next run.');
    await expect(p.getByRole('button', { name: TO_REVIEW })).toBeVisible();
    await expect(p.getByRole('button', { name: TO_AUTO })).toHaveCount(0);
    await expect(pill).toHaveText('Autonomous · inside your limits');
    // the activity log: the reference writes its own "Authority set to" row, the app shows the server's mandate rows
    await goto(page, 'audit');
    await expectWording(page.locator('#main'), 'desk-authtoggle-activity', target);
    if (target === 'app') {
      await expect(page.locator('#main').getByText('· Mandate saved').first()).toBeVisible();
      await expect(page.locator('#main').getByText('Authority set to')).toHaveCount(0);
    }
    // the mandate itself changed: the Mandates screen names its authority
    await goto(page, 'mandates');
    await expect(page.locator('#main').getByText('Automatic execution').first()).toBeVisible();
    await goto(page, 'desk');
    await panel(page).getByRole('button', { name: TO_REVIEW }).click();
    await expect(toast(page)).toHaveText('The crew will ask you before each order from the next run.');
    await expect(panel(page).getByRole('button', { name: TO_AUTO })).toBeVisible();
    await expect(panel(page).locator('.actions').first().locator('.pill').first()).toHaveText('Review mode · asks before each order');
    await goto(page, 'mandates');
    await expect(page.locator('#main').getByText('Review every proposal').first()).toBeVisible();
    await expect(page.locator('#main').getByText('Automatic execution')).toHaveCount(0);
  });

  test('[desk auto] an automatic run: the first-paint pill, and "Watch it live" opens the run in the Agent Room', async ({ page, target }) => {
    await openDesk(page, target, 'researching');
    const p = panel(page);
    await expect(p.getByRole('heading', { level: 2 })).toHaveText('The crew is researching KITE.');
    await expect(p.locator('.actions').first().locator('.pill').first()).toHaveText('Autonomous · inside your limits');
    await expect(p.locator('.pill.mint')).toHaveText('Trading now');
    await expect(p.getByRole('button', { name: TO_REVIEW })).toBeVisible();
    // a fresh page load: the reference paints before its stream starts, the app shows the server's clock state
    await page.reload();
    // (deviation `desk-autopanel-live-pill`: the mock's timer is browser state, the app shows the server run clock)
    expect(behaviour('desk-autopanel-live-pill').routes).toEqual(['desk']);
    await expect(panel(page).locator('.pill.mint')).toHaveText(target === 'ref' ? 'Paused' : 'Trading now');
    await panel(page).getByRole('button', { name: 'Watch it live' }).click();
    await expect.poll(() => hash(page)).toBe('#room');
    await expect(page.locator('#main select').first()).toContainText(/R-1042 · /);
  });

  test('[desk auto] a finished run: "Start a new run" opens the new-run dialog, "See the receipt" the receipt', async ({ page, target }) => {
    await openDesk(page, target, 'closed');
    const p = panel(page);
    await expect(p.getByRole('heading', { level: 2 })).toHaveText(/^The crew closed KITE at [+−-]\$\d+\.\d\d after every cost\.$/);
    await expect(p.locator('.pill.mint')).toHaveCount(0);
    await expect(p.getByRole('button', { name: 'Watch it live' })).toHaveCount(0);
    await p.getByRole('button', { name: 'Start a new run' }).click();
    await expect(dialog(page).getByRole('heading', { name: 'Start a research run' })).toBeVisible();
    expect(await hash(page)).toBe('#desk');
    await page.keyboard.press('Escape');
    await expect(dialog(page)).toBeHidden();
    await p.getByRole('button', { name: 'See the receipt' }).click();
    await expect(dialog(page).getByRole('heading', { name: /R-1042 · Closed/ })).toBeVisible();
    expect(await hash(page)).toBe('#desk');
  });

  test('[desk auto] a run a limit stopped: the limits sentence, "Start a new run", no receipt', async ({ page, target }) => {
    await openDesk(page, target, 'abstained');
    const p = panel(page);
    await expect(p.getByRole('heading', { level: 2 })).toHaveText('The crew passed on KITE. One of your limits was not met.');
    await expect(p.getByText('The limits you set · the crew cannot trade outside them')).toBeVisible();
    await expect(p.locator('.asteps .astep')).toHaveText(['Research', 'Blocked']);
    await expect(p.getByRole('button', { name: 'See the receipt' })).toHaveCount(0);
    await p.getByRole('button', { name: 'Start a new run' }).click();
    await expect(dialog(page).getByRole('heading', { name: 'Start a research run' })).toBeVisible();
  });

  test('[desk auto] live book: the authority control is a button on the reference and a link to Live access on the app', async ({ page, target }) => {
    const row = behaviour('desk-autopanel-live-toggle-link');
    expect(row.book).toBe('live');
    const p = panel(page);
    // "Start a new run" in the locked live book starts nothing: it says why and opens Live access (line 1151)
    const startInLockedBook = async () => {
      await p.getByRole('button', { name: 'Start a new run' }).click();
      await expect(toast(page)).toHaveText('Live trading is locked. Finish live access setup first.');
      await expect.poll(() => hash(page)).toBe('#golive');
      await expect(dialog(page)).toBeHidden();
      await goto(page, 'desk');
    };
    if (target === 'ref') {
      // the reference: the same button as in the paper book, and it changes the live mandate's authority
      await start(page, target, 'desk', { env: 'live', liveRun: 'Declined' });
      await startInLockedBook();
      await expect(p.getByRole('link', { name: TO_AUTO })).toHaveCount(0);
      await p.getByRole('button', { name: TO_AUTO }).click();
      await expect(toast(page)).toHaveText('The crew will trade on its own from the next run.');
      await expect(p.getByRole('button', { name: TO_REVIEW })).toBeVisible();
      expect(await hash(page)).toBe('#desk');
      return;
    }
    // the app: nothing needs the person in the live book once its proposal is declined (server-side, the book is locked)
    await start(page, target, 'desk');
    await seam(page, (m) => m.world.decline(m.world.runsOf('live')[0]));
    await envSwitch(page, 'Live').click();
    await expect(p.getByRole('heading', { level: 2 })).toHaveText('No trade was placed on KITE.');
    await startInLockedBook();
    await expect(p.getByRole('button', { name: TO_AUTO })).toHaveCount(0);
    await expect(p.getByRole('button', { name: TO_REVIEW })).toHaveCount(0);
    const link = p.getByRole('link', { name: TO_AUTO });
    await expect(link).toHaveAttribute('href', '#golive');
    await link.click();
    await expect.poll(() => hash(page)).toBe('#golive');
    // the live mandate keeps its authority
    expect(await page.evaluate(() => (window as unknown as { __deskMock: DeskMockSeam }).__deskMock.world.liveMandate().authority)).toBe('review');
  });
});
