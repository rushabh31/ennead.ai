/**
 * Phase live only (DESK_LIVE_TRADING=enabled on the API and the worker). Alpaca live has never been exercised against
 * the real service, and no Alpaca host is reachable in this stack: the unlock must reach the venue read and FAIL
 * CLOSED (stay locked, show the server's reason). Recorded sessions in the live book never produce an order.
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
  LIVE_INPUT,
  LIVE_ONLY,
  liveAccess,
  lockedBanner,
  nav,
  note,
  open,
  reload,
  saveLiveSteps,
  setBook,
  step,
  test,
  toastMark,
} from './stack';

test.describe('live trading enabled by the operator', { tag: LIVE_ONLY }, () => {
  test('live access steps 1 to 4 save and persist after a reload', async ({ page }, t) => {
    test.setTimeout(300_000);
    expect((await liveAccess(page)).operator_enabled).toBe(true);
    await page.goto('/#desk');
    await ensureClosedPaperTrade(page, t);
    await saveLiveSteps(page);
    await reload(page, 'golive');
    await expectSteps(page);
    const access = await liveAccess(page);
    note(t, 'live-access after the steps', JSON.stringify({ connection_gateway: access.connection_gateway, live_ready: access.live_ready, blocked_reason: access.blocked_reason, revision: access.revision }));
  });

  test('unlock with GO LIVE is refused when the venue cannot be read: the live book stays locked and says why', async ({ page }, t) => {
    test.setTimeout(300_000);
    await page.goto('/#desk');
    await ensureClosedPaperTrade(page, t);
    await saveLiveSteps(page);
    await reload(page, 'golive');

    // every precondition but the venue holds, so a refusal can only come from the venue read
    const ready = await liveAccess(page);
    note(t, 'live-access before unlock', JSON.stringify({ operator_enabled: ready.operator_enabled, connection_gateway: ready.connection_gateway, steps: ready.steps.map((x: { key: string; done: boolean }) => x.key + ':' + x.done) }));
    expect(ready.operator_enabled).toBe(true);
    for (const key of ['broker', 'paper_proof', 'limits', 'authority']) expect(step(ready, key).done, `step ${key} done`).toBe(true);
    // step 1 chose an Alpaca live connection for the live account: the live-access view names it (step "broker":
    // broker "Alpaca"; live_access::save_broker creates it with environment live). GET /v1/connections cannot show it:
    // it lists one tile per broker (storage connections::list dedups by broker), so the paper Alpaca tile hides it.
    const chosen = step(ready, 'broker');
    expect(chosen.broker, 'the live account chose Alpaca in step 1').toBe('Alpaca');
    expect(chosen.alias).toBe(LIVE_INPUT.alias);

    const refusal = await tryUnlock(page);
    note(t, 'unlock answer (Alpaca live never exercised against the real service)', `${refusal.status} ${refusal.code} "${refusal.message}"`);
    expect(refusal.status).toBeGreaterThanOrEqual(400);

    const access = await liveAccess(page);
    note(t, 'live-access after the refusal', JSON.stringify({ unlocked: access.unlocked, live_ready: access.live_ready, blocked_reason: access.blocked_reason, revocable: access.revocable }));
    expect(access.unlocked).toBe(false);
    expect(access.live_ready).toBe(false);
    const me = await get(page, '/v1/me');
    expect(me.accounts.find((a: { environment: string }) => a.environment === 'live')?.enabled, 'the live account is not enabled for entries').toBe(false);

    // the refusal survives a reload: still locked, the unlock is offered again
    await reload(page, 'golive');
    await expect(page.getByRole('button', { name: 'Unlock live trading' })).toBeVisible();
    await setBook(page, 'Live');
    await nav(page, 'desk');
    await expect(lockedBanner(page)).toBeVisible();
    await expect(page.locator('.livestrip')).not.toContainText('Live authority expires');
  });

  test('recorded-session runs in the live book never produce an order', async ({ page }, t) => {
    const { live } = await accounts(page);
    await open(page, 'room');
    await setBook(page, 'Live');
    const mark = await toastMark(page);
    await page.locator('#main .roomtop').getByRole('button', { name: 'New research run' }).click();
    await expectToast(page, mark, 'Live trading is locked. Finish live access setup first.');
    await expect(page).toHaveURL(/#golive$/);
    await expect(dialog(page)).toBeHidden();

    const mandates = (await get(page, `/v1/accounts/${live}/mandates`)).items as { mandate_id: string; name: string }[];
    note(t, 'live mandates', mandates.map((m) => m.name).join(', ') || '(none: the live limits were not saved in this stack yet)');
    for (const m of mandates) {
      const recorded = await call(
        page,
        'POST',
        `/v1/mandates/${m.mandate_id}/runs`,
        { variant: 'full_team', pace_mode: 'stream', trigger: 'manual', seed: 42, fixture: 'earnings-session' },
        idem(),
      );
      note(t, `recorded run in the live book (${m.name})`, `${recorded.status} ${JSON.stringify(recorded.json)}`);
      expect(recorded.status).toBe(403);
      expect(recorded.json?.code).toBe('LIVE_DISABLED');
    }
    expect((await get(page, `/v1/accounts/${live}/orders`)).items).toEqual([]);
    expect((await get(page, `/v1/accounts/${live}/runs`)).items).toEqual([]);
    const activity = (await get(page, '/v1/activity')).items as { kind: string }[];
    expect(activity.filter((a) => a.kind === 'Live trace'), 'no live trade trace line').toEqual([]);
    await expectNoLiveOrderClaims(page);
  });
});
