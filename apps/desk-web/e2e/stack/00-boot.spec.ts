/**
 * Both phases. The app boots signed in (the session of the global setup); loaded once, every one of the 17 screens
 * renders through the rail in both themes without a console error or a failed /v1 request; a cold load of three
 * screens does too; idle and with a running run the app stays within its /v1 request budget and is never rate
 * limited; the live book renders locked, and the Paper / Live switch moves the screens to the other book and survives
 * a reload.
 */
import type { Page } from '@playwright/test';
import {
  accounts,
  approveButton,
  approvePaper,
  book,
  closeDialog,
  dialogTitle,
  expect,
  expectToast,
  get,
  liveAccess,
  lockedBanner,
  nav,
  note,
  open,
  PHASE,
  ready,
  reload,
  ROUTES,
  selectedRun,
  setBook,
  setSpeed,
  setTheme,
  SIGNED_OUT,
  startRecordedRun,
  TERMINAL,
  test,
  toastMark,
  waitRunStatus,
  type Route,
  type Watch,
} from './stack';

test('boots signed in on the desk of the fresh install', async ({ page }, t) => {
  await open(page, 'desk');
  const me = await get(page, '/v1/me');
  await expect(page.locator('#nav .acct')).toContainText(me.user.display_name);
  await expect(page.locator('#main')).not.toContainText(SIGNED_OUT);
  await expect(book(page, 'Paper')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('#crumb')).toHaveText('Desk');
  const { paper } = await accounts(page);
  const runs = await get(page, `/v1/accounts/${paper}/runs`);
  note(t, 'paper runs at boot', (runs.items as { display_id: string; status: string }[]).map((r) => `${r.display_id} ${r.status}`).join(', ') || '(none)');
  note(t, 'phase', `${PHASE}; operator_enabled=${(await liveAccess(page)).operator_enabled}`);
});

/** The screen's checks: rendered, finished loading, no console error, no failed /v1 request, no page error. */
async function expectClean(page: Page, watch: Watch, route: Route, label: string): Promise<void> {
  await expect.soft(page.locator('#main'), `${label} finished loading`).not.toContainText('Loading…', { timeout: 15_000 });
  expect.soft(watch.failed.map((f) => `${f.method} ${f.path} ${f.status} ${f.message ?? ''}`), `failed /v1 requests on ${label}`).toEqual([]);
  expect.soft(watch.console, `console errors on ${label}`).toEqual([]);
  expect.soft(watch.pageErrors, `page errors on ${label}`).toEqual([]);
  void route;
}

test('every screen renders through the rail in both themes with no console error and no failed /v1 request', async ({ page, watch }, t) => {
  test.setTimeout(240_000);
  // loaded once; from here on a user moves with the rail and the theme button, no reload
  await open(page, 'desk');
  await setTheme(page, 'light');
  try {
    for (const theme of ['light', 'dark'] as const) {
      if (theme === 'dark') {
        watch.reset();
        await setTheme(page, 'dark');
      }
      for (const route of ROUTES) {
        watch.reset();
        await nav(page, route);
        await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
        await expectClean(page, watch, route, `#${route} (${theme})`);
      }
    }
    // the preference is the workspace's: a reload keeps the theme
    await reload(page, 'audit');
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
  } finally {
    await setTheme(page, 'light');
  }
  note(t, 'routes', ROUTES.length + ' screens x 2 themes, rail navigation, one page load');
});

test('a cold load of the desk, the Agent Room and Live access has no console error and no failed /v1 request', async ({ page, watch }) => {
  for (const route of ['desk', 'room', 'golive'] as const) {
    watch.reset();
    await open(page, route);
    await expectClean(page, watch, route, `cold #${route}`);
    watch.reset();
    await reload(page, route);
    await expectClean(page, watch, route, `reloaded #${route}`);
  }
});

/** Over 60 s of wall time, the app's own /v1 requests (the harness's reads are not page requests). */
const WINDOW_MS = 60_000;
const BUDGET_IDLE = 60;
const BUDGET_RUNNING = 120;

test('open and idle on the desk for 60 s, the app stays within its request budget and is never rate limited', async ({ page, watch }, t) => {
  test.setTimeout(150_000);
  await open(page, 'desk');
  await expect(page.locator('#main')).not.toContainText('Loading…', { timeout: 15_000 });
  watch.reset();
  // measuring a rate needs the wall clock to pass: this wait is the measurement, not a guess at readiness
  await page.waitForTimeout(WINDOW_MS);
  const requests = [...watch.requests];
  const limited = watch.failed.filter((f) => f.status === 429);
  note(t, 'idle desk, 60 s', `${requests.length} /v1 requests (budget ${BUDGET_IDLE}): ${summarize(requests)}`);
  expect(limited.map((f) => `${f.method} ${f.path}`), 'no 429 while idle').toEqual([]);
  expect(requests.length, `the app's /v1 requests in 60 s idle on the desk`).toBeLessThanOrEqual(BUDGET_IDLE);
});

test('60 s in the Agent Room with a running recorded run stays within the request budget and is never rate limited', async ({ page, watch }, t) => {
  test.setTimeout(300_000);
  await page.goto('/#desk');
  const run = await startRecordedRun(page, t);
  watch.reset();
  const until = Date.now() + WINDOW_MS;
  // research runs on its own; when the decision comes inside the window, approve it so the run keeps moving
  let approved = false;
  const remaining = () => Math.max(0, until - Date.now());
  if (await approveButton(page).waitFor({ state: 'visible', timeout: remaining() }).then(() => true, () => false)) {
    await approvePaper(page);
    approved = true;
  }
  // the rest of the window is the measurement
  if (remaining() > 0) await page.waitForTimeout(remaining());
  const requests = [...watch.requests];
  const limited = watch.failed.filter((f) => f.status === 429);
  note(t, 'room with a running run, 60 s', `${run.displayId} (approved inside the window: ${approved}); ${requests.length} /v1 requests (budget ${BUDGET_RUNNING}): ${summarize(requests)}`);
  expect(limited.map((f) => `${f.method} ${f.path}`), 'no 429 with a running run').toEqual([]);
  expect(requests.length, `the app's /v1 requests in 60 s in the Room with a running run`).toBeLessThanOrEqual(BUDGET_RUNNING);

  // leave nothing open for the next spec. At 1x the run can close inside the window: its receipt is then open over
  // the Room (first stack run), so close it and only drive a run that is still going.
  await closeDialog(page);
  if (!TERMINAL.test((await selectedRun(page)).split(' · ')[1] ?? '')) {
    if (!approved) {
      await waitRunStatus(page, run.displayId, 'Review ready', 120_000);
      await approvePaper(page);
    }
    await setSpeed(page, 4);
    await waitRunStatus(page, run.displayId, TERMINAL, 120_000);
    await expect(dialogTitle(page)).toHaveText(run.displayId + ' · Closed', { timeout: 20_000 });
    await closeDialog(page);
  }
});

/** "GET /v1/accounts/{id}/summary x12, ..." with ids folded */
function summarize(requests: string[]): string {
  const counts = new Map<string, number>();
  for (const r of requests) {
    const k = r.replace(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g, '{id}');
    counts.set(k, (counts.get(k) ?? 0) + 1);
  }
  return [...counts].sort((a, b) => b[1] - a[1]).map(([k, n]) => `${k} x${n}`).join(', ');
}

test('the locked live book renders every screen, each behind the locked banner except Live access', async ({ page, watch }, t) => {
  test.setTimeout(150_000);
  await open(page, 'desk');
  await setBook(page, 'Live');
  const access = await liveAccess(page);
  expect(access.live_ready, 'the live book is not ready in this stack').toBe(false);
  // loaded once; a user moves through the live book with the rail, no reload
  for (const route of ROUTES) {
    watch.reset();
    await nav(page, route);
    await expect(book(page, 'Live')).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('.livestrip')).toContainText('LIVE');
    if (route === 'golive') await expect(lockedBanner(page)).toHaveCount(0);
    else {
      await expect(lockedBanner(page)).toBeVisible();
      await expect(lockedBanner(page).getByRole('link', { name: 'Set up live access' })).toHaveAttribute('href', '#golive');
    }
    expect.soft(watch.failed.filter((f) => f.status >= 500 || f.status === 0).map((f) => `${f.method} ${f.path} ${f.status}`), `5xx or unanswered /v1 requests on live #${route}`).toEqual([]);
    expect.soft(watch.pageErrors, `page errors on live #${route}`).toEqual([]);
    if (watch.failed.length) note(t, `live #${route} 4xx`, watch.failed.map((f) => `${f.method} ${f.path} ${f.status} ${f.code ?? ''} ${f.message ?? ''}`).join(' | '));
  }
});

test('the Paper / Live switch moves the screens to the other book and survives a reload', async ({ page }) => {
  const { live } = await accounts(page);
  await open(page, 'orders');
  await expect(page.locator('#main .pagehead p')).toContainText('Confirmed paper exposure');
  await expect(page.locator('.livestrip')).toHaveCount(0);

  let mark = await toastMark(page);
  await book(page, 'Live').click();
  await expect(book(page, 'Live')).toHaveAttribute('aria-pressed', 'true');
  await expect(book(page, 'Paper')).toHaveAttribute('aria-pressed', 'false');
  await expectToast(page, mark, 'Live book · same screens, same controls');
  await expect(page.locator('.livestrip')).toContainText('LIVE');
  await expect(page.locator('body')).toHaveClass(/is-live/);
  await expect(page.locator('#main .pagehead p')).toContainText('Confirmed live exposure');
  await expect(lockedBanner(page)).toBeVisible();

  await reload(page, 'orders');
  await expect(book(page, 'Live')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('#main .pagehead p')).toContainText('Confirmed live exposure');
  const liveOrders = await get(page, `/v1/accounts/${live}/orders`);
  if (liveOrders.items.length === 0) await expect(page.locator('#main .empty')).toHaveText('No live orders yet. Open the Agent Room to review the proposed entry.');

  mark = await toastMark(page);
  await book(page, 'Paper').click();
  await expect(book(page, 'Paper')).toHaveAttribute('aria-pressed', 'true');
  await expectToast(page, mark, 'Paper book · simulated cash');
  await expect(page.locator('.livestrip')).toHaveCount(0);
  await expect(page.locator('body')).not.toHaveClass(/is-live/);
  await expect(page.locator('#main .pagehead p')).toContainText('Confirmed paper exposure');
});
