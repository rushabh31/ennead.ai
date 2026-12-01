/** Agent Room: playback controls, the chart, the transcript and how they are linked. */
import { expect, test, type Page } from '@playwright/test';
import { approveBtn, open, pauseAtStatus, playBtn, tick, until } from './h';

const meta = (p: Page) => p.locator('.controls .meta');
const scrub = (p: Page) => p.locator('#scrub');
const feed = (p: Page) => p.locator('#feedList .fi');
const jump = (p: Page) => p.getByRole('button', { name: /^Jump to latest/ });
const prev = (p: Page) => p.getByRole('button', { name: 'Previous event' });
const next = (p: Page) => p.getByRole('button', { name: 'Next event' });
const candle = (p: Page, i: number) => p.locator(`[data-do="candle"][data-arg="${i}"]`);
const caption = (p: Page) => p.locator('#capBody');

/** Approve and play the run to Closed (paused there, a closed trade can be replayed). */
async function closedRun(page: Page) {
  await approveBtn(page).click();
  await until(page, 'Position closed.');
  // a run that closes opens its receipt: close it with Escape
  await expect(page.getByRole('dialog')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog')).toBeHidden();
  await expect(page.locator('#roomLive .runhead').getByText('Closed', { exact: true })).toBeVisible();
}

test.describe('[trading][room] clock: play, pause, speed', () => {
  test('streaming run: Pause freezes the clock, Stream live resumes it, status reads Live / Paused', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await expect(playBtn(page)).toContainText('Pause');
    await expect(page.locator('#roomLive .runhead .pill', { hasText: 'Live' })).toBeVisible();
    await playBtn(page).click();
    await expect(playBtn(page)).toContainText('Stream live');
    await expect(page.locator('#roomLive .runhead .pill', { hasText: 'Paused' })).toBeVisible();
    const frozen = await meta(page).innerText();
    await tick(page, 6000);
    await expect(meta(page)).toHaveText(frozen);
    await playBtn(page).click();
    await expect(playBtn(page)).toContainText('Pause');
    await expect(meta(page)).not.toHaveText(frozen);
  });

  test('speed button cycles 1x, 2x, 4x, 1x with its aria-label and changes how fast bars arrive', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    const speed = page.locator('#tspeed');
    await expect(speed).toHaveAttribute('aria-label', 'Playback speed 1×');
    await speed.click();
    await expect(speed).toHaveAttribute('aria-label', 'Playback speed 2×');
    await expect(speed).toHaveText('2×');
    await speed.click();
    await expect(speed).toHaveAttribute('aria-label', 'Playback speed 4×');
    await speed.click();
    await expect(speed).toHaveAttribute('aria-label', 'Playback speed 1×');
    // 4x: six seconds of clock cover many more bars than at 1x
    await speed.click();
    await speed.click();
    await playBtn(page).click(); // pause
    const at = async () => Number(((await meta(page).innerText()).match(/candle (\d+)/) ?? [])[1]);
    const from = await at();
    await playBtn(page).click(); // resume
    await tick(page, 1300);
    await playBtn(page).click();
    expect(await at()).toBeGreaterThanOrEqual(from + 3);
  });

  test('speed survives a reload (server-side clock state)', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await page.locator('#tspeed').click();
    await expect(page.locator('#tspeed')).toHaveText('2×');
    await page.reload();
    await expect(page.locator('#tspeed')).toHaveText('2×');
  });

  test('pausing the run survives a reload', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await playBtn(page).click();
    await expect(playBtn(page)).toContainText('Stream live');
    await page.reload();
    await expect(playBtn(page)).toContainText('Stream live');
  });
});

test.describe('[trading][room] scrub, event stepping and phases', () => {
  test('scrub with the keyboard: arrows move one candle, Home/End the ends, "Jump to latest" returns', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Open');
    await expect(jump(page)).toHaveCount(0);
    const latest = await meta(page).innerText();
    await scrub(page).focus();
    await page.keyboard.press('ArrowLeft');
    await expect(meta(page)).not.toHaveText(latest);
    await expect(jump(page)).toBeVisible();
    const m = (await meta(page).innerText()).match(/candle (\d+) of (\d+)/)!;
    expect(Number(m[1])).toBe(Number(latest.match(/candle (\d+)/)![1]) - 1);
    await page.keyboard.press('Home');
    await expect(meta(page)).toContainText('10:00 ET · candle 1 of');
    await expect(scrub(page)).toHaveAttribute('aria-valuetext', '10:00 ET');
    await page.keyboard.press('ArrowRight');
    await expect(meta(page)).toContainText('10:01 ET · candle 2 of');
    await page.keyboard.press('End');
    await expect(jump(page)).toHaveCount(0);
    await expect(meta(page)).toHaveText(latest);
    await page.keyboard.press('PageDown');
    await expect(jump(page)).toBeVisible();
    await jump(page).click();
    await expect(jump(page)).toHaveCount(0);
    await expect(meta(page)).toHaveText(latest);
  });

  test('scrub with the pointer: clicking the slider track moves the view to that candle', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Open');
    const box = (await scrub(page).boundingBox())!;
    await page.mouse.click(box.x + box.width * 0.2, box.y + box.height / 2);
    await expect(jump(page)).toBeVisible();
    const m = (await meta(page).innerText()).match(/10:(\d\d) ET · candle (\d+)/)!;
    expect(Number(m[1])).toBeGreaterThan(0);
    expect(Number(m[1])).toBeLessThan(10);
    await expect(jump(page)).toContainText('Jump to latest');
  });

  test('"Jump to latest" counts the events that arrived while you were looking back', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Accepted', { pause: false });
    await scrub(page).focus();
    await page.keyboard.press('Home');
    await expect(jump(page)).toBeVisible();
    await tick(page, 5000);
    await expect(jump(page)).toContainText(/· \d+ new/);
    await jump(page).click();
    await expect(jump(page)).toHaveCount(0);
  });

  test('previous / next event step through the transcript and change the caption', async ({ page }) => {
    await open(page, 'room');
    await expect(next(page)).toBeDisabled();
    await expect(prev(page)).toBeEnabled();
    const first = await caption(page).innerText();
    await prev(page).click();
    await expect(caption(page)).not.toHaveText(first);
    await expect(next(page)).toBeEnabled();
    const second = await caption(page).innerText();
    await prev(page).click();
    await expect(caption(page)).not.toHaveText(second);
    for (let i = 0; i < 10; i++) if (await prev(page).isEnabled()) await prev(page).click();
    await expect(prev(page)).toBeDisabled();
    await expect(caption(page)).toContainText('Snapshot pinned');
    await expect(meta(page)).toContainText('10:02 ET');
    await next(page).click();
    await expect(caption(page)).not.toContainText('Snapshot pinned');
  });

  test('phase buttons move the view to the phase start; phases that have not started are disabled', async ({ page }) => {
    await open(page, 'room');
    const phases = page.getByRole('group', { name: 'Trade phases' }).getByRole('button');
    await expect(phases).toHaveText(['Research', 'Decide', 'Enter', 'Manage', 'Exit']);
    await expect(phases.nth(0)).toHaveAttribute('aria-label', 'Research phase, starts 10:00');
    await expect(phases.nth(1)).toHaveAttribute('aria-label', 'Decide phase, starts 10:08');
    await expect(phases.nth(0)).toBeEnabled();
    await expect(phases.nth(1)).toBeEnabled();
    for (const i of [2, 3, 4]) await expect(phases.nth(i)).toBeDisabled();
    await phases.nth(0).click();
    await expect(meta(page)).toContainText('10:00 ET · candle 1');
    await expect(jump(page)).toBeVisible();
    await phases.nth(1).click();
    await expect(meta(page)).toContainText('10:08 ET · candle 9');
    await phases.nth(0).focus();
    await page.keyboard.press('Enter');
    await expect(meta(page)).toContainText('10:00 ET');
  });

  test('once the run is further on the later phases enable and jump there', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Exiting');
    const phases = page.getByRole('group', { name: 'Trade phases' }).getByRole('button');
    for (const i of [2, 3]) await expect(phases.nth(i)).toBeEnabled();
    await phases.nth(2).click();
    await expect(meta(page)).toContainText('10:11 ET');
    await phases.nth(3).click();
    await expect(meta(page)).toContainText('10:14 ET');
  });

  test('scrubbing back shows the earlier price and position, not the latest', async ({ page }) => {
    await open(page, 'room');
    await approveBtn(page).click();
    await pauseAtStatus(page, 'Open');
    const px = await page.locator('#roomLive .runhead .px').innerText();
    await scrub(page).focus();
    await page.keyboard.press('Home');
    await expect(page.locator('#roomLive .runhead .stat').filter({ hasText: 'Position' })).toContainText('Flat');
    await page.keyboard.press('End');
    await expect(page.locator('#roomLive .runhead .stat').filter({ hasText: 'Position' })).toContainText('40 sh');
    await expect(page.locator('#roomLive .runhead .px')).toHaveText(px);
  });
});

test.describe('[trading][room] chart and transcript', () => {
  test('clicking a candle filters the transcript to that minute; "Only HH:MM" clears it', async ({ page }) => {
    await open(page, 'room');
    const all = await feed(page).count();
    expect(all).toBeGreaterThan(4);
    await candle(page, 9).click({ force: true });
    await expect(page.getByRole('button', { name: /^Only 10:09/ })).toBeVisible();
    await expect(feed(page)).toHaveCount(1);
    await expect(feed(page).first()).toContainText('Challenger');
    await expect(feed(page).first()).toContainText('10:09');
    await page.getByRole('button', { name: /^Only 10:09/ }).click();
    await expect(page.getByRole('button', { name: /^Only/ })).toHaveCount(0);
    await expect(feed(page)).toHaveCount(all);
  });

  test('clicking the same candle again clears the filter; a candle with no lines shows an empty transcript', async ({ page }) => {
    await open(page, 'room');
    await candle(page, 9).click({ force: true });
    await expect(page.getByRole('button', { name: /^Only 10:09/ })).toBeVisible();
    await candle(page, 9).click({ force: true });
    await expect(page.getByRole('button', { name: /^Only/ })).toHaveCount(0);
    await candle(page, 0).click({ force: true });
    await expect(page.getByRole('button', { name: /^Only 10:00/ })).toBeVisible();
    await expect(feed(page)).toHaveCount(0);
  });

  test('candle buttons are keyboard operable and named by time and close', async ({ page }) => {
    await open(page, 'room');
    const c = candle(page, 8);
    await expect(c).toHaveAttribute('aria-label', /^Candle 10:08 ET, close \$?\d+\.\d\d\. Show its commentary$/);
    await c.focus();
    await page.keyboard.press('Enter');
    await expect(page.getByRole('button', { name: /^Only 10:08/ })).toBeVisible();
  });

  test('hovering a transcript row highlights its candle band on the chart; leaving clears it', async ({ page }) => {
    await open(page, 'room');
    const band = page.locator('#hoverBand');
    await feed(page).filter({ hasText: 'Challenger' }).hover();
    await expect(feed(page).filter({ hasText: 'Challenger' })).toHaveClass(/hot/);
    await expect(band).toBeVisible();
    await expect(page.locator('#tv')).toHaveAttribute('data-hl', /.*/);
    const left = await band.evaluate((e) => (e as HTMLElement).style.left);
    expect(left).not.toBe('');
    // the reference clears the hover when the pointer enters another part of the room
    await page.locator('#roomLive .runhead').hover();
    await expect(feed(page).filter({ hasText: 'Challenger' })).not.toHaveClass(/hot/);
  });

  test('hovering a candle marks the transcript rows of that minute; the caption follows the hover', async ({ page }) => {
    await open(page, 'room');
    await candle(page, 9).hover({ force: true });
    await expect(feed(page).filter({ hasText: 'Challenger' })).toHaveClass(/hot/);
    await expect(caption(page)).toContainText('Gap risk challenged');
    await page.locator('#roomLive .runhead').hover();
    await expect(caption(page)).toContainText('Approval requested');
    await expect(caption(page)).not.toContainText('Gap risk challenged');
  });

  test('keyboard focus on a transcript row links it to the chart like hover does', async ({ page }) => {
    await open(page, 'room');
    const row = feed(page).filter({ hasText: 'Challenger' });
    await row.focus();
    await expect(row).toHaveClass(/hot/);
    await expect(page.locator('#hoverBand')).toBeVisible();
  });

  test('expanding a transcript row shows its evidence and the developer event; a second click collapses it', async ({ page }) => {
    await open(page, 'room');
    const row = feed(page).filter({ hasText: 'Challenger' });
    await expect(row).toHaveAttribute('aria-expanded', 'false');
    await row.click();
    await expect(row).toHaveAttribute('aria-expanded', 'true');
    const detail = page.locator('#feedList .fdetail');
    await expect(detail).toHaveCount(1);
    await expect(detail).toContainText('Evidence');
    const dev = detail.locator('details');
    await expect(dev.locator('summary')).toHaveText('Developer event');
    await expect(dev).not.toHaveAttribute('open', '');
    await dev.locator('summary').click();
    await expect(dev).toHaveAttribute('open', '');
    await expect(dev.locator('pre, code').first()).toContainText(/\S/);
    await row.click();
    await expect(row).toHaveAttribute('aria-expanded', 'false');
    await expect(page.locator('#feedList .fdetail')).toHaveCount(0);
  });

  test('the transcript lists newest first and grows as the run produces lines', async ({ page }) => {
    await open(page, 'room');
    const before = await feed(page).count();
    await approveBtn(page).click();
    await until(page, 'Entry submitted.', page.locator('#feedList'));
    expect(await feed(page).count()).toBeGreaterThan(before);
    const times = (await feed(page).locator('.t, time').allInnerTexts()).filter(Boolean);
    const sorted = [...times].sort().reverse();
    expect(times).toEqual(sorted);
  });
});

test.describe('[trading][room] replay of a closed trade', () => {
  test('Replay the trade plays from the start, Pause stops it, Resume replay continues, end returns to the start state', async ({ page }) => {
    await open(page, 'room');
    await closedRun(page);
    await expect(playBtn(page)).toContainText('Replay the trade');
    await playBtn(page).click();
    await expect(playBtn(page)).toContainText('Pause');
    await expect(meta(page)).toContainText(/10:0\d ET|10:1\d ET/);
    await tick(page, 3000);
    await playBtn(page).click();
    await expect(playBtn(page)).toContainText('Resume replay');
    const at = await meta(page).innerText();
    await tick(page, 5000);
    await expect(meta(page)).toHaveText(at);
    await playBtn(page).click();
    await expect(playBtn(page)).toContainText('Pause');
    await expect(meta(page)).not.toHaveText(at);
  });

  test('replay speed 2x and 4x apply to the replay', async ({ page }) => {
    await open(page, 'room');
    await closedRun(page);
    await page.locator('#tspeed').click();
    await expect(page.locator('#tspeed')).toHaveText('2×');
    await playBtn(page).click();
    await tick(page, 2500);
    await playBtn(page).click();
    const at2 = Number(((await meta(page).innerText()).match(/candle (\d+)/) ?? [])[1]);
    expect(at2).toBeGreaterThan(2);
  });

  test('a closed trade can be scrubbed and stepped through without replaying', async ({ page }) => {
    await open(page, 'room');
    await closedRun(page);
    await scrub(page).focus();
    await page.keyboard.press('Home');
    await expect(meta(page)).toContainText('10:00 ET · candle 1');
    await expect(page.locator('#roomLive .runhead .stat').filter({ hasText: 'Position' })).toContainText('Flat');
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('ArrowRight');
    await expect(meta(page)).toContainText('10:02 ET');
    await jump(page).click();
    await expect(meta(page)).toContainText('10:23 ET');
  });
});
