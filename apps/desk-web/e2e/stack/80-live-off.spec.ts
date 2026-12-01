/**
 * Phase off only (DESK_LIVE_TRADING unset on the API and the worker). The live book is locked and says why, the
 * live-access steps can be saved but the unlock is refused with the server's reason, starting a run in the live book
 * is refused, and nothing in the UI claims a live order was sent.
 */
import { expectNoLiveOrderClaims, expectSteps, tryUnlock } from './live';
import {
  accounts,
  call,
  dialog,
  ensureClosedPaperTrade,
  expect,
  expectToast,
  get,
  idem,
  liveAccess,
  lockedBanner,
  nav,
  note,
  OFF_ONLY,
  open,
  reload,
  saveLiveSteps,
  setBook,
  test,
  toastMark,
} from './stack';

test.describe('live trading off', { tag: OFF_ONLY }, () => {
  test('the live book is locked and shows the server reason', async ({ page }, t) => {
    const access = await liveAccess(page);
    note(t, 'live-access', JSON.stringify({ operator_enabled: access.operator_enabled, live_ready: access.live_ready, unlocked: access.unlocked, blocked_reason: access.blocked_reason }));
    expect(access.operator_enabled).toBe(false);
    expect(access.live_ready).toBe(false);
    expect(access.blocked_reason, 'the server says why live is locked').toBeTruthy();

    await open(page, 'desk');
    await setBook(page, 'Live');
    await expect(lockedBanner(page)).toBeVisible();
    await expect(lockedBanner(page).locator('.t span')).toHaveText(access.blocked_reason);
    await nav(page, 'golive');
    await expect(page.locator('#main .notice.warn')).toHaveText(access.blocked_reason);
    await reload(page, 'golive');
    await expect(page.locator('#main .notice.warn')).toHaveText(access.blocked_reason);
  });

  test('live access steps can be saved and persist, but the unlock is refused with the server reason', async ({ page }, t) => {
    test.setTimeout(300_000);
    await page.goto('/#desk');
    await ensureClosedPaperTrade(page, t);
    await saveLiveSteps(page);
    await reload(page, 'golive');
    await expectSteps(page);

    const refusal = await tryUnlock(page);
    note(t, 'unlock answer', `${refusal.status} ${refusal.code} "${refusal.message}"`);
    expect(refusal.status).toBeGreaterThanOrEqual(400);
    const after = await liveAccess(page);
    expect(after.unlocked).toBe(false);
    expect(after.live_ready).toBe(false);
    await setBook(page, 'Live');
    await nav(page, 'orders');
    await expect(lockedBanner(page)).toBeVisible();
  });

  test('starting a run in the live book is refused and nothing claims a live order was sent', async ({ page }, t) => {
    const { live } = await accounts(page);
    await open(page, 'room');
    await setBook(page, 'Live');
    const mark = await toastMark(page);
    await page.locator('#main .roomtop').getByRole('button', { name: 'New research run' }).click();
    await expectToast(page, mark, 'Live trading is locked. Finish live access setup first.');
    await expect(page).toHaveURL(/#golive$/);
    await expect(dialog(page)).toBeHidden();

    // the server refuses a live run whatever the UI does (a recorded session and a Market run)
    const mandates = (await get(page, `/v1/accounts/${live}/mandates`)).items as { mandate_id: string; name: string }[];
    note(t, 'live mandates', mandates.map((m) => m.name).join(', ') || '(none: the live limits were not saved in this stack yet)');
    for (const m of mandates) {
      const common = { variant: 'full_team', pace_mode: 'stream', trigger: 'manual', seed: 42 };
      const recorded = await call(page, 'POST', `/v1/mandates/${m.mandate_id}/runs`, { ...common, fixture: 'earnings-session' }, idem());
      const market = await call(page, 'POST', `/v1/mandates/${m.mandate_id}/runs`, { ...common, run_source: 'market', symbol: 'AAPL' }, idem());
      note(t, `live run refusals (${m.name})`, `recorded ${recorded.status} ${JSON.stringify(recorded.json)} | market ${market.status} ${JSON.stringify(market.json)}`);
      expect(recorded.status).toBe(403);
      expect(recorded.json?.code).toBe('LIVE_DISABLED');
      expect(market.status, 'a live Market run is refused').toBeGreaterThanOrEqual(400);
      expect(market.status).toBeLessThan(500);
    }

    // nothing was ordered, received or traced in the live book
    expect((await get(page, `/v1/accounts/${live}/orders`)).items).toEqual([]);
    expect((await get(page, `/v1/accounts/${live}/receipts`)).items).toEqual([]);
    expect((await get(page, `/v1/accounts/${live}/runs`)).items).toEqual([]);
    const activity = (await get(page, '/v1/activity')).items as { kind: string; message: string }[];
    expect(activity.filter((a) => a.kind === 'Live trace'), 'no live trade trace line').toEqual([]);
    await expectNoLiveOrderClaims(page);
  });
});
