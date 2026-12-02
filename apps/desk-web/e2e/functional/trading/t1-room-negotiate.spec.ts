/**
 * T1 shard S2 (L2): the negotiable plan in a real browser on the mock dev server, cases N-01..N-19 of
 * docs/superpowers/specs/ennead7/tests/T1-desk-room-e2e.md section 3 (the L1 file covers N-07, N-12, N-15, N-16, N-20..N-22).
 * Requests are counted on the in-page mock (`window.__deskMock.calls`); the mock answers fetch in the page, so
 * Playwright's network layer never sees them. Stale terms_digest is 412 PRECONDITION_FAILED (rulings section 21).
 */
import { expect, test, type Page } from '@playwright/test';
import { approveBtn, open, switchBook, tick, until } from './h';

/* eslint-disable @typescript-eslint/no-explicit-any */
type W = { __deskMock: any };
const callsOf = (page: Page, op?: string): Promise<{ operation: string; headers: Record<string, string>; body: any; url: string }[]> =>
  page.evaluate((o) => (window as unknown as W).__deskMock.calls.filter((c: any) => !o || c.operation === o).map((c: any) => ({ operation: c.operation, headers: c.headers, body: c.body, url: c.url })), op);
const total = (page: Page) => page.evaluate(() => (window as unknown as W).__deskMock.calls.length);
const reads = async (page: Page) => (await callsOf(page, 'getPlanOptions')).length;
const drafts = (page: Page) => page.evaluate(() => Object.keys(sessionStorage).filter((k) => k.startsWith('desk.planDraft:')));
const card = (page: Page) => page.locator('.callcard');
const stop = (page: Page) => page.locator('#drag-stop');
const t2 = (page: Page) => page.locator('#drag-t2');
const press = async (page: Page, id: string, key: string, n = 1) => {
  await page.locator(id).focus();
  for (let i = 0; i < n; i++) await page.keyboard.press(key);
};
/** the grid the card reads, from the mock itself */
const grid = (page: Page): Promise<any> =>
  page.evaluate(async () => {
    const m = (window as unknown as W).__deskMock;
    const last = m.calls.filter((c: any) => c.operation === 'getPlanOptions').at(-1);
    return (await m.fetch(last.url.split('?')[0])).json();
  });
const pointOf = (g: any, s: string, t: string) => g.points.find((p: any) => p.stop_trigger === s && p.target2 === t);

/** drag a handle to the y of `price` in the plot (the mock's fixed 49.30..51.30 scale), in steps with the clock ticked */
async function dragTo(page: Page, kind: 'stop' | 't2', price: number, release = true) {
  const handle = page.locator('#drag-' + kind);
  const [h, p] = [await handle.boundingBox(), await page.locator('#tv .plot').boundingBox()];
  if (!h || !p) throw new Error('no layout for the handle');
  const y = p.y + ((51.3 - price) / 2) * p.height;
  await page.mouse.move(h.x + h.width / 2, h.y + h.height / 2);
  await page.mouse.down();
  for (let i = 1; i <= 6; i++) {
    await page.mouse.move(h.x + h.width / 2, h.y + h.height / 2 + ((y - (h.y + h.height / 2)) * i) / 6);
    await tick(page, 20);
  }
  if (release) {
    await page.mouse.up();
    await tick(page, 20);
  }
}
const spyAnnounce = (page: Page) =>
  page.evaluate(() => {
    const live = document.querySelectorAll('[aria-live]');
    const seen: string[] = ((window as any).__said = []);
    const obs = new MutationObserver(() => live.forEach((l) => l.textContent && seen.push(l.textContent)));
    live.forEach((l) => obs.observe(l, { childList: true, characterData: true, subtree: true }));
  });
const said = (page: Page): Promise<string[]> => page.evaluate(() => (window as any).__said ?? []);

test.describe('[T1][room-negotiate]', () => {
  test('[T1][N-01] first paint: handles in tab order, crew point on the card, one plan-options read while idle', async ({ page }) => {
    await open(page, 'room');
    const seg = page.getByRole('group', { name: 'View' });
    await expect(seg.getByRole('button')).toHaveText(['Live', 'Story', 'Crew', 'Evidence']);
    await expect(seg.getByRole('button', { name: 'Live' })).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('#tv .drag')).toHaveCount(2);
    expect(await page.locator('#tv .drag').evaluateAll((l) => l.map((x) => x.id))).toEqual(['drag-stop', 'drag-t2']);
    await expect(card(page).locator('.eyebrow').first()).toHaveText('Your call · Portfolio planner asks');
    await expect(card(page).locator('.draghint')).toHaveText(
      'Negotiate it: drag the Stop or Target 2 handle on the chart and watch these numbers and the crew’s view update.',
    );
    await expect(card(page)).toContainText('Risk against reward · 1.4 to 1');
    await expect(card(page).locator('.rr i')).toHaveCount(3);
    await expect(card(page).locator('.rr + .row')).toHaveText('−$24.80+$18.00 at T1 · +$16.05 at T2');
    await expect(page.locator('#tv .tag', { hasText: /^STOP 49\.50$/ })).toBeVisible();
    await expect(page.locator('#tv .tag', { hasText: /^T2 51\.10$/ })).toBeVisible();
    await expect(page.locator('#tv')).toContainText('Target 2 · +$16.05');
    await expect(page.locator('#tv')).toContainText('Risk · −$24.80');
    // tab order: focus the stop handle, Tab reaches the T2 handle next among handles
    await stop(page).focus();
    await page.keyboard.press('Tab');
    await expect(t2(page)).toBeFocused();
    const n = await reads(page);
    expect(n).toBe(1);
    await tick(page, 1000);
    expect(await reads(page)).toBe(n);
  });

  test('[T1][N-02] a stop drag makes no request, snaps to the grid, announces once on release', async ({ page }) => {
    await open(page, 'room');
    await spyAnnounce(page);
    const before = await total(page);
    await dragTo(page, 'stop', 49.65, false);
    await expect(stop(page)).toHaveClass(/dragging/);
    expect((await said(page)).filter((s) => /^Stop \$/.test(s))).toHaveLength(0);
    await page.mouse.up();
    await tick(page, 50);
    expect(await total(page)).toBe(before);
    await expect(stop(page)).toHaveAttribute('aria-label', /^Stop at 49\.65\. /);
    const v = /Stop at (\d+\.\d\d)\./.exec((await stop(page).getAttribute('aria-label'))!)![1]!;
    expect(v).toMatch(/^\d+\.\d\d$/);
    await expect(page.locator('#tv .tag', { hasText: 'STOP 49.65' })).toBeVisible();
    await expect(card(page).locator('.quad em').first()).toHaveText('crew proposed $49.50');
    await expect(card(page).locator('.draghint')).toContainText('You changed the crew’s plan.');
    await expect(card(page).getByRole('button', { name: 'Reset to the crew’s plan' })).toBeVisible();
    const g = await grid(page);
    const p = pointOf(g, '49.65', '51.10');
    await expect(card(page).locator('.quad')).toContainText('−$' + p.planned_loss);
    await expect(page.locator('.ladder')).toHaveAttribute('aria-label', /stop at 49\.65/);
    expect((await said(page)).filter((s) => s.startsWith('Stop $49.65. Planned loss'))).toHaveLength(1);
  });

  test('[T1][N-03] a Target 2 drag shows the server strings of that point', async ({ page }) => {
    await open(page, 'room');
    const before = await total(page);
    await dragTo(page, 't2', 51.2);
    await expect(t2(page)).toHaveAttribute('aria-label', /^Target 2 at 51\.20\. /);
    expect(await total(page)).toBe(before);
    const p = pointOf(await grid(page), '49.50', '51.20');
    await expect(card(page)).toContainText('Risk against reward · ' + p.risk_reward_label);
    await expect(card(page).locator('.rr + .row')).toHaveText(`−$${p.planned_loss}+$${p.reward_target1} at T1 · +$${p.reward_target2} at T2`);
    const flex = await card(page).locator('.rr i').evaluateAll((l) => l.map((i) => (i as HTMLElement).style.flexGrow || (i as HTMLElement).style.flex));
    expect(flex.map((f) => String(parseFloat(f)))).toEqual([p.planned_loss, p.reward_target1, p.reward_target2].map((x: string) => String(parseFloat(x))));
    await expect(page.locator('#tv .tag', { hasText: 'T2 51.20' })).toBeVisible();
  });

  test('[T1][N-04] arrow keys move one grid step with no requests; Home and End do nothing', async ({ page }) => {
    await open(page, 'room');
    const before = await total(page);
    await press(page, '#drag-stop', 'ArrowUp');
    await expect(stop(page)).toHaveAttribute('aria-label', /^Stop at 49\.55\. /);
    await press(page, '#drag-stop', 'ArrowDown', 2);
    await expect(stop(page)).toHaveAttribute('aria-label', /^Stop at 49\.45\. /);
    await press(page, '#drag-t2', 'ArrowUp');
    await expect(t2(page)).toHaveAttribute('aria-label', /^Target 2 at 51\.15\. /);
    await press(page, '#drag-t2', 'Home');
    await press(page, '#drag-t2', 'End');
    await expect(t2(page)).toHaveAttribute('aria-label', /^Target 2 at 51\.15\. /);
    // at the minimum the key is a no-op
    await press(page, '#drag-t2', 'ArrowDown', 7);
    await expect(t2(page)).toHaveAttribute('aria-label', /^Target 2 at 50\.90\. /);
    expect(await total(page)).toBe(before);
  });

  test('[T1][N-05] twenty ArrowUp presses clamp at 49.95', async ({ page }) => {
    await open(page, 'room');
    const before = await total(page);
    await press(page, '#drag-stop', 'ArrowUp', 20);
    await expect(stop(page)).toHaveAttribute('aria-label', /^Stop at 49\.95\. /);
    expect(await total(page)).toBe(before);
  });

  test('[T1][N-06] moving both handles back to the crew point clears the draft key', async ({ page }) => {
    await open(page, 'room');
    await press(page, '#drag-stop', 'ArrowUp', 2);
    await press(page, '#drag-t2', 'ArrowDown');
    const keys = await drafts(page);
    expect(keys).toHaveLength(1);
    expect(keys[0]).toMatch(/^desk\.planDraft:[^:]+:(sha256:)?[0-9a-f]{64}$/);
    await press(page, '#drag-stop', 'ArrowDown', 2);
    await press(page, '#drag-t2', 'ArrowUp');
    expect(await drafts(page)).toEqual([]);
    await expect(card(page).locator('.draghint')).toContainText('Negotiate it:');
  });

  test('[T1][N-08] a blocking point: .issue.block, Approve disabled, no duplicate gate Notice', async ({ page }) => {
    await open(page, 'room');
    await press(page, '#drag-stop', 'ArrowDown');
    await expect(stop(page)).toHaveAttribute('aria-label', /^Stop at 49\.45\. /);
    const p = pointOf(await grid(page), '49.45', '51.10');
    const block = p.issues.find((i: any) => i.blocking);
    await expect(card(page).locator('.issue.block')).toContainText(block.text);
    await expect(card(page).locator('.votes > span').nth(block.role)).toHaveAttribute('style', /var\(--red\)/);
    await expect(approveBtn(page)).toBeDisabled();
    await expect(card(page).locator('.notice')).toHaveCount(0);
  });

  test('[T1][N-09] non-blocking issues keep Approve enabled', async ({ page }) => {
    await open(page, 'room');
    const g = await grid(page);
    await press(page, '#drag-stop', 'ArrowUp', 2);
    const inside = pointOf(g, '49.60', '51.10').issues.find((i: any) => i.code === 'STOP_INSIDE_RECENT_RANGE');
    await expect(card(page).locator('.issues')).toContainText('Technical analyst:');
    await expect(card(page).locator('.issues')).toContainText(inside.text);
    await expect(card(page).locator('.issue.block')).toHaveCount(0);
    await expect(approveBtn(page)).toBeEnabled();
    await press(page, '#drag-stop', 'ArrowDown', 2);
    await press(page, '#drag-t2', 'ArrowDown');
    const below = pointOf(g, '49.50', '51.05').issues.find((i: any) => i.code === 'TARGET2_BELOW_MODEL');
    expect(below.text).toMatch(/^A final target of \$51\.05 gives up \$\d+\.\d\d of modelled reward\.$/);
    await expect(card(page).locator('.issues')).toContainText(below.text);
    await press(page, '#drag-t2', 'ArrowUp', 3);
    const above = pointOf(g, '49.50', '51.20').issues.find((i: any) => i.code === 'TARGET2_BEYOND_MODEL');
    expect(above.text).toMatch(/^A final target of \$51\.20 is beyond the move the model supports\. It may not fill before the .+ time limit\.$/);
    await expect(card(page).locator('.issues')).toContainText(above.text);
    await expect(approveBtn(page)).toBeEnabled();
  });

  test('[T1][N-10] Reset makes no request, drops the draft and announces', async ({ page }) => {
    await open(page, 'room');
    await spyAnnounce(page);
    await press(page, '#drag-stop', 'ArrowUp', 2);
    const before = await total(page);
    await card(page).getByRole('button', { name: 'Reset to the crew’s plan' }).click();
    await tick(page, 50);
    expect(await total(page)).toBe(before);
    expect(await drafts(page)).toEqual([]);
    expect(await said(page)).toContain('Back to the crew’s plan.');
    await expect(stop(page)).toHaveAttribute('aria-label', /^Stop at 49\.50\. /);
  });

  test('[T1][N-11] approve with a draft: one POST with plan_override, handles gone, the human’s terms kept', async ({ page }) => {
    await open(page, 'room');
    await spyAnnounce(page);
    await press(page, '#drag-stop', 'ArrowUp', 2);
    await press(page, '#drag-t2', 'ArrowUp');
    const p = pointOf(await grid(page), '49.60', '51.15');
    await approveBtn(page).click();
    await expect(page.locator('#tv .drag')).toHaveCount(0);
    const posts = await callsOf(page, 'approveDecision');
    expect(posts).toHaveLength(1);
    expect(posts[0]!.body.plan_override).toEqual({ stop_trigger: '49.60', target2: '51.15', terms_digest: p.terms_digest });
    expect.soft(posts[0]!.headers['idempotency-key'], 'Idempotency-Key header').toMatch(new RegExp('approve:' + p.terms_digest + '$'));
    // announce() writes the live region 30 ms after the approval's response (src/shell/announce.ts): wait for it
    await expect.poll(() => said(page)).toContain('Paper order approved. Entry submitted.');
    await expect(page.locator('#tv .tag', { hasText: 'STOP 49.60' })).toBeVisible();
    await expect(page.locator('#tv .tag', { hasText: 'T2 51.15' })).toBeVisible();
    await expect(page.locator('.ladder')).toHaveAttribute('aria-label', /stop at 49\.60/);
    await expect(page.locator('.ladder')).toHaveAttribute('aria-label', /target 2 at 51\.15/);
    expect(await drafts(page)).toEqual([]);
  });

  test('[T1][N-13] 412 PRECONDITION_FAILED: the fresh point at once, no auto retry, a new key on the next click', async ({ page }) => {
    await open(page, 'room');
    await press(page, '#drag-t2', 'ArrowUp');
    const p = pointOf(await grid(page), '49.50', '51.15');
    await page.evaluate((cur) => {
      (window as unknown as W).__deskMock.failNext('approveDecision', 412, 'PRECONDITION_FAILED', 'The terms changed. Review them and approve again.', { current: cur });
    }, { ...p, planned_loss: '24.90', terms_digest: 'f'.repeat(64) });
    const r0 = await reads(page);
    // hold the refetch so the fresh point is on screen before the new grid lands
    await page.evaluate(() => ((window as any).__release = (window as unknown as W).__deskMock.hold('getPlanOptions')));
    await approveBtn(page).click();
    await expect(card(page)).toContainText('The terms changed. Review them and approve again.');
    await expect(card(page)).toContainText('−$24.90');
    await tick(page, 500);
    expect(await callsOf(page, 'approveDecision')).toHaveLength(1);
    await expect(page.locator('body')).not.toContainText('TERMS_CHANGED');
    // the second click, while the fresh point is still on screen, is a new request under a new key
    await approveBtn(page).click();
    await expect.poll(async () => (await callsOf(page, 'approveDecision')).length).toBe(2);
    await page.evaluate(() => (window as any).__release());
    await expect.poll(() => reads(page)).toBeGreaterThan(r0);
    const [a, b] = await callsOf(page, 'approveDecision');
    expect(b!.headers['idempotency-key']).not.toBe(a!.headers['idempotency-key']);
  });

  test('[T1][N-14] 422 POLICY_REJECTED: one Notice line per violation, draft and handles kept', async ({ page }) => {
    await open(page, 'room');
    await press(page, '#drag-t2', 'ArrowUp');
    const r0 = await reads(page);
    await page.evaluate(() =>
      (window as unknown as W).__deskMock.failNext('approveDecision', 422, 'POLICY_REJECTED', 'This order would exceed a loss limit.', {
        gate: 'LOSS_LIMIT',
        violations: [
          { field: 'plan_override.stop_trigger', message: 'A planned loss of $26.80 is over your $25.00 per-trade limit.' },
          { field: 'plan_override.stop_trigger', message: 'Today’s losses would pass the daily limit.' },
        ],
      }),
    );
    await approveBtn(page).click();
    await expect(card(page).locator('.notice span[style]')).toHaveText([
      'A planned loss of $26.80 is over your $25.00 per-trade limit.',
      'Today’s losses would pass the daily limit.',
    ]);
    expect(await drafts(page)).toHaveLength(1);
    await expect(page.locator('#tv .drag')).toHaveCount(2);
    await expect.poll(() => reads(page)).toBeGreaterThan(r0);
  });

  test('[T1][N-17] a run event during a drag keeps the same handle node', async ({ page }) => {
    await open(page, 'room');
    const node = await stop(page).elementHandle();
    await dragTo(page, 'stop', 49.6, false);
    await expect(stop(page)).toHaveClass(/dragging/);
    const r0 = await reads(page);
    await tick(page, 4000); // the run clock emits events while the mouse is down
    expect(await node!.evaluate((n) => n.isConnected)).toBe(true);
    await expect(stop(page)).toHaveClass(/dragging/);
    await page.mouse.up();
    await tick(page, 50);
    await expect(stop(page)).toHaveAttribute('aria-label', /^Stop at 49\.60\. /);
    // events in one tick coalesce: never more than one read per tick of events
    expect((await reads(page)) - r0).toBeLessThanOrEqual(2);
  });

  test('[T1][N-18] no handles when scrubbed, in other views, after the answer; handles return on live', async ({ page }) => {
    await open(page, 'room');
    await expect(page.locator('#tv .drag')).toHaveCount(2);
    await page.locator('#scrub').focus();
    await page.keyboard.press('ArrowLeft');
    await expect(page.locator('#tv .drag')).toHaveCount(0);
    await expect(page.locator('#tfollow')).toContainText('Jump to latest');
    await page.locator('#tfollow').click();
    await expect(page.locator('#tv .drag')).toHaveCount(2);
    for (const v of ['Story', 'Crew', 'Evidence']) {
      await page.getByRole('group', { name: 'View' }).getByRole('button', { name: v }).click();
      await expect(page.locator('#tv .drag')).toHaveCount(0);
    }
    await page.getByRole('group', { name: 'View' }).getByRole('button', { name: 'Live' }).click();
    await expect(page.locator('#tv .drag')).toHaveCount(2);
    // a closed trade (replay) has none, and the history card keeps the amended numbers
    await press(page, '#drag-stop', 'ArrowUp', 2);
    await approveBtn(page).click();
    await until(page, 'Position closed.');
    await expect(page.locator('#tv .drag')).toHaveCount(0);
    await expect(page.locator('#main')).toContainText('You approved the paper order at');
    await page.locator('#scrub').focus();
    await page.keyboard.press('ArrowLeft');
    await expect(page.locator('#tv .drag')).toHaveCount(0);
  });

  test('[T1][N-18b] editable:false: no handles, the server reason is shown', async ({ page }) => {
    await open(page, 'room');
    // a refused approval refetches the grid; the override answers that read
    await page.evaluate(() => {
      const m = (window as unknown as W).__deskMock;
      m.override('getPlanOptions', (g: any) => ({ ...g, editable: false, not_editable_reason: 'The plan is locked while the quote refreshes.' }));
      m.failNext('approveDecision', 422, 'POLICY_REJECTED', 'This order would exceed a loss limit.', { gate: 'LOSS_LIMIT', violations: [{ field: 'x', message: 'Over the limit.' }] });
    });
    await approveBtn(page).click();
    await expect.poll(() => reads(page)).toBeGreaterThan(1);
    await expect(page.locator('#tv .drag')).toHaveCount(0);
    await expect(card(page)).toContainText('The plan is locked while the quote refreshes.');
  });

  test('[T1][N-19] the Live book, locked: handles and a draft work, the gate Notice shows, Approve is disabled', async ({ page }) => {
    await open(page, 'room');
    const paperReads = await reads(page);
    await switchBook(page, 'Live');
    // the paper run's two handles are still on screen while the live room loads: wait for the LIVE run's card and its
    // own plan options, or the key lands on a handle that is about to be replaced
    await expect(page.getByRole('button', { name: /^Review live order/ })).toBeVisible();
    await expect.poll(() => reads(page)).toBeGreaterThan(paperReads);
    await expect(page.locator('#tv .drag')).toHaveCount(2);
    await press(page, '#drag-stop', 'ArrowUp');
    await expect(stop(page)).toHaveAttribute('aria-label', /^Stop at 49\.55\. /);
    await expect(card(page).locator('.quad em').first()).toHaveText('crew proposed $49.50');
    await expect(card(page).locator('.notice.bad')).toContainText('Live trading is locked');
    await expect(page.getByRole('button', { name: /^Review live order/ })).toBeDisabled();
    expect(await callsOf(page, 'approveDecision')).toHaveLength(0);
  });
});
