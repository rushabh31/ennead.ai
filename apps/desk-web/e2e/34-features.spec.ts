/**
 * Feature interactions, reference against app (mock mode). Parity (20/30) proves DOM at seeded states; this proves each
 * feature DOES something, on both sides, from a matched state (the seeded paper book at Review ready, or the same run
 * after the same approve-and-close clicks). Names are `[feature N][ref|app] ...`.
 * Where a ruling row in deviations.ts applies, the app side is asserted against that row.
 */
import { expect, test, type Page } from '@playwright/test';
import { DEVIATIONS, type BehaviourDeviation } from './deviations';
import { callCard, dialog, openClosed, openReview, roomView, TARGETS } from './features';
import { openView } from './driver';
import { SUBJECT } from './env';
import { goto, hash, start, toast } from './flows';

const behaviour = (id: string): BehaviourDeviation => {
  const d = DEVIATIONS.find((x) => x.id === id);
  if (!d || d.kind !== 'behaviour') throw new Error('no behaviour deviation ' + id);
  return d;
};
const norm = (s: string) => s.replace(/\s+/g, ' ').trim();
const text = async (page: Page, sel: string) => norm(await page.locator(sel).first().innerText());

for (const target of TARGETS) {
  test.describe(`[features][${target}]`, () => {
    test(`[feature 1][${target}] Ctrl K opens "Ask the desk"; Escape closes it and returns focus`, async ({ page }) => {
      await openReview(page, target, 'desk');
      await page.locator('body').click({ position: { x: 1, y: 1 } });
      await page.keyboard.press('Control+k');
      await expect(dialog(page).getByRole('heading', { name: 'Ask the desk' })).toBeVisible();
      await page.keyboard.press('Escape');
      await expect(dialog(page)).toBeHidden();
      // focus is back on the control that was last focused (the reference restores it to the opener, the body here)
      const focus = await page.evaluate(() => {
        const a = document.activeElement;
        return a ? a.tagName.toLowerCase() : null;
      });
      expect(['body', 'button']).toContain(focus);
      expect(await page.evaluate(() => !document.querySelector('#dialog')?.contains(document.activeElement))).toBe(true);
    });

    test(`[feature 2][${target}] stop handle: ArrowDown x2 gives 49.40, -$28.80, a $25.00 objection; Reset restores the plan`, async ({ page }) => {
      await openReview(page, target);
      const stop = page.locator('.drag.stop');
      await stop.focus();
      await page.keyboard.press('ArrowDown');
      await page.keyboard.press('ArrowDown');
      await expect(stop).toHaveAttribute('aria-label', /^Stop at 49\.40\./);
      await expect(callCard(page)).toContainText('−$28.80');
      await expect(page.locator('.callcard .issue').filter({ hasText: 'Planner' }).first()).toContainText('$25.00');
      await expect(page.locator('[data-do=planReset]')).toBeVisible();
      await page.locator('[data-do=planReset]').click();
      await expect(stop).toHaveAttribute('aria-label', /^Stop at 49\.50\./);
      await expect(callCard(page)).toContainText('$49.50');
      await expect(callCard(page)).toContainText('−$24.80');
      await expect(page.locator('[data-do=planReset]')).toHaveCount(0);
    });

    test(`[feature 3][${target}] Target 2 handle: dragging it up changes the reward text`, async ({ page }) => {
      await openReview(page, target);
      // the reference moves a handle in requestAnimationFrame, which a paused clock never runs: let time flow
      await page.clock.resume();
      const t2 = page.locator('.drag.t2');
      const before = await text(page, '.callcard');
      const [h, plot] = [await t2.boundingBox(), await page.locator('#tv .plot').boundingBox()];
      if (!h || !plot) throw new Error('no layout for the handle');
      // the mock's fixed 49.30–51.30 price scale (see 32-plan.spec.ts): drag Target 2 up to 51.25
      await page.mouse.move(h.x + h.width / 2, h.y + h.height / 2);
      await page.mouse.down();
      await page.mouse.move(h.x + h.width / 2, plot.y + ((51.3 - 51.25) / 2) * plot.height, { steps: 8 });
      await page.mouse.up();
      await expect.poll(() => text(page, '.callcard')).not.toBe(before);
    });

    test(`[feature 4][${target}] equity chart: arrow keys inspect a day, a pinned point can be cleared, 1W changes the since-date`, async ({ page }) => {
      await openReview(page, target, 'performance');
      const wrap = page.locator('#eqwrap');
      await expect(wrap).toBeVisible();
      await wrap.focus();
      await page.keyboard.press('ArrowLeft');
      await expect(page.locator('#eqRead')).toContainText('on Nov 19');
      const box = await wrap.boundingBox();
      if (!box) throw new Error('no layout for the equity chart');
      await page.mouse.click(box.x + box.width * 0.5, box.y + box.height * 0.5);
      await page.mouse.move(box.x + box.width * 0.9, box.y + box.height * 0.5);
      await expect(page.locator('[data-do=eqClear]')).toBeVisible();
      // leave the chart first: the reference repaints the hint on focusout, which would swallow a click on the button
      await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
      await page.locator('[data-do=eqClear]').click();
      await expect(page.locator('[data-do=eqClear]')).toHaveCount(0);
      await page.locator('[data-do=period][data-arg="1W"]').click();
      await expect(page.locator('#eqRead')).toContainText('since Nov 14');
    });

    test(`[feature 5][${target}] room views at Closed: Evidence, Story, Crew`, async ({ page }) => {
      await openClosed(page, target);
      await roomView(page, 'Evidence');
      await expect(page.locator('#main h2')).toHaveCount(11);
      await expect(page.locator('#main .ev')).toHaveCount(28);
      await roomView(page, 'Story');
      await expect.poll(() => page.locator('.sstep').count()).toBeGreaterThanOrEqual(20);
      await expect(page.locator('.storypin').first()).toHaveCSS('position', 'sticky');
      await page.locator('[data-do=storyStep]').nth(5).click();
      await roomView(page, 'Crew');
      await expect(page.locator('[data-do=teamNode]')).toHaveCount(11);
      expect(await page.locator('#main svg path').count()).toBeGreaterThan(80);
      await page.locator('[data-do=teamNode]').nth(4).click();
      await expect(page.locator('.crewbot')).toBeVisible();
    });

    test(`[feature 6][${target}] transcript: feedOpen shows the evidence behind a line`, async ({ page }) => {
      await openClosed(page, target);
      const lines = page.locator('[data-do=feedOpen]');
      const n = await lines.count();
      expect(n).toBeGreaterThan(10);
      const withEvidence = page.locator('.fdetail', { hasText: 'Evidence behind this line' });
      for (let i = 0; i < n && !(await withEvidence.count()); i++) await lines.nth(i).click();
      await expect(withEvidence.first()).toBeVisible();
      await expect(withEvidence.first().locator('.ev').first()).toBeVisible();
    });

    test(`[feature 7][${target}] Ask: "move the stop to 49.40" offers Apply; Apply lands on the Room with the stop at 49.40 and a toast`, async ({ page }) => {
      await openReview(page, target, 'desk');
      await page.locator('body').click({ position: { x: 1, y: 1 } });
      await page.keyboard.press('Control+k');
      const d = dialog(page);
      await expect(d.getByRole('heading', { name: 'Ask the desk' })).toBeVisible();
      const input = d.getByRole('textbox', { name: 'Ask the desk' });
      await input.fill('move the stop to 49.40');
      await input.press('Enter');
      const apply = d.locator('[data-do=askApply]');
      await expect(apply).toBeVisible();
      await apply.click();
      await expect(dialog(page)).toBeHidden();
      await expect.poll(() => hash(page)).toBe('#room');
      await expect(page.locator('.drag.stop')).toHaveAttribute('aria-label', /^Stop at 49\.40\./);
      await expect(toast(page)).toBeVisible();
      await expect(page.locator('[data-do=planReset]')).toBeVisible();
    });

    test(`[feature 8][${target}] Models: the Frugal preset stages 9 changes with Discard and publish; Discard removes the staged state`, async ({ page }) => {
      await openReview(page, target, 'models');
      const sum = page.locator('.sumbar');
      await expect(sum).toContainText('All agents published');
      await expect(page.getByRole('button', { name: 'Discard' })).toHaveCount(0);
      // Balanced is the published mix (nothing to stage); Frugal differs on all nine agents
      await page.locator('[data-do=routePreset]').nth(1).click();
      await expect(sum).toContainText('9 staged changes');
      await expect(sum.getByRole('button', { name: 'Discard' })).toBeVisible();
      await expect(sum.getByRole('button', { name: /^Test & publish routing/ })).toBeVisible();
      await expect(sum).toContainText('$0.16');
      await sum.getByRole('button', { name: 'Discard' }).click();
      await expect(sum).toContainText('All agents published');
      await expect(page.getByRole('button', { name: 'Discard' })).toHaveCount(0);
      await expect(sum).toContainText('$0.70');
    });

    test(`[feature 9][${target}] Live access: only the exact phrase can unlock (ruling golive-exact-phrase)`, async ({ page }) => {
      await openClosed(page, target);
      await goto(page, 'golive');
      await page.getByLabel('Account alias').fill('Main live account');
      await page.getByLabel('Credential reference').fill('vault:broker/alpaca-live');
      await page.getByRole('button', { name: 'Save connection' }).click();
      await page.getByRole('button', { name: 'Save live limits' }).click();
      await page.getByRole('button', { name: 'Save authority' }).click();
      const unlock = page.locator('[data-do=liveArm]');
      const phrase = page.getByLabel('Type GO LIVE to unlock the live book');
      await expect(unlock).toBeDisabled();
      for (const typed of ['G', 'GO', 'GO LIV', 'GO LIVE NOW', 'Go Liv', 'live']) {
        await phrase.fill(typed);
        await expect(unlock, typed).toBeDisabled();
      }
      // the one place the sides differ: the reference trims and upper-cases, the app sends exactly what was typed
      const row = behaviour('golive-exact-phrase');
      expect(row.ref).toContain('go live');
      await phrase.fill('go live');
      if (target === 'ref' || SUBJECT === 'ref') await expect(unlock).toBeEnabled();
      else await expect(unlock).toBeDisabled();
      await phrase.fill('GO LIVE');
      await expect(unlock).toBeEnabled();
      // nothing is clicked: the live book stays locked
      await expect(page.locator('.livestrip, #livestrip').first()).not.toContainText('Live trading is unlocked');
    });

    test(`[feature 10][${target}] phone 390x844: bottom nav of 4 items and More, All screens, floating Ask`, async ({ page }) => {
      await page.setViewportSize({ width: 390, height: 844 });
      await openReview(page, target, 'desk');
      const qn = page.locator('#quicknav');
      await expect(qn).toBeVisible();
      await expect(qn.getByRole('link')).toHaveCount(4);
      await expect(qn.getByRole('button', { name: 'More' })).toBeVisible();
      await qn.getByRole('button', { name: 'More' }).click();
      await expect(dialog(page).getByRole('heading', { name: 'All screens' })).toBeVisible();
      await page.keyboard.press('Escape');
      await expect(dialog(page)).toBeHidden();
      await expect(page.locator('.fab')).toBeVisible();
      await page.locator('.fab').click();
      await expect(dialog(page).getByRole('heading', { name: 'Ask the desk' })).toBeVisible();
    });

    test(`[feature 11][${target}] Desk autonomous panel: five steps, four limits, three actions`, async ({ page }) => {
      const panel = page.locator('#main .deskq section.card.clear');
      // the reference's own automatic book; the app's mock world in the same state (driver.ts DESK_STATES)
      await openView(page, { target, route: 'desk', view: { desk: 'researching' } });
      if (target === 'app') await page.clock.resume();
      await expect(panel.getByRole('heading', { level: 2 })).toHaveText('The crew is researching KITE.');
      await expect(panel.locator('.asteps .astep')).toHaveText(['Research', 'Decide', 'Enter', 'Manage', 'Exit']);
      await expect(panel.locator('.quad > *')).toHaveCount(4);
      await expect(panel.locator('.quad')).toContainText('Capital');
      await expect(panel.locator('.quad')).toContainText('Loss per day');
      await expect(panel.locator('.actions button')).toHaveText(['Watch it live', 'Edit limits', 'Ask me before each order']);
    });

    test(`[feature 11b][${target}] authToggle: the review book after a decline becomes the autonomous panel`, async ({ page }) => {
      const panel = page.locator('#main .deskq section.card.clear');
      await openView(page, { target, route: 'desk', view: { desk: 'declined' } });
      if (target === 'app') await page.clock.resume();
      await expect(panel.locator('.actions button')).toHaveText(['Start a new run', 'Edit limits', 'Let the crew trade on its own']);
      await panel.getByRole('button', { name: 'Let the crew trade on its own' }).click();
      await expect(panel.locator('.actions button')).toHaveText(['Start a new run', 'Edit limits', 'Ask me before each order']);
      await expect(panel.locator('.actions .pill').first()).toHaveText('Autonomous · inside your limits');
      await expect(panel.locator('.quad > *')).toHaveCount(4);
    });
  });
}

// Live readiness (P6): states the mock reference has no equivalent of (the health report's `live` block), asserted on the app only.
test.describe('[features][app] live exits-only', () => {
  test('[feature 12][app] Go live is locked and says why when the live worker is exits-only', async ({ page }) => {
    await start(page, 'app', 'desk');
    await page.clock.resume();
    await page.evaluate(() =>
      (window as any).__deskMock.override('getHealthReport', (j: any) => ({
        ...j,
        live: { mode: 'exits_only', operator_enabled: false, live_ready: false, live_exposure: true, worker_healthy: true, venue_break: null },
      })),
    );
    await goto(page, 'golive');
    await expect(page.locator('#main')).toContainText('only closing your open live position');
    for (const id of ['#armText', '#armBtn']) {
      const el = page.locator(id);
      if (await el.count()) await expect(el).toBeDisabled();
    }
  });
});
