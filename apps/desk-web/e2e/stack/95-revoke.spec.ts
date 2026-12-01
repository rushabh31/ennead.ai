/**
 * Phase live only, last file (a revoke cannot be undone from the UI). Safety controls' "Revoke and lock" against the
 * server's own view: the button is offered exactly when the server says there is something to revoke; a revoke locks
 * the live book and the server records it. The server's fields are written to the annotations.
 */
import {
  activityMark,
  call,
  ensureClosedPaperTrade,
  expect,
  expectNewActivity,
  expectToast,
  liveAccess,
  LIVE_ONLY,
  lockedBanner,
  nav,
  note,
  reload,
  response,
  saveLiveSteps,
  setBook,
  test,
  toastMark,
} from './stack';

test('revoke live authority from Safety controls, as the server allows it', { tag: LIVE_ONLY }, async ({ page }, t) => {
  test.setTimeout(300_000);
  await page.goto('/#desk');
  await ensureClosedPaperTrade(page, t);
  await saveLiveSteps(page);

  const access = await liveAccess(page);
  note(t, 'live-access before revoke', JSON.stringify({ unlocked: access.unlocked, live_ready: access.live_ready, revocable: access.revocable, revoked_at: access.revoked_at, blocked_reason: access.blocked_reason }));
  // what the server says can be revoked (its `revocable`; without it, an unlock that was granted)
  const offered = !access.revoked_at && (typeof access.revocable === 'boolean' ? access.revocable : !!access.unlocked);

  await setBook(page, 'Live');
  await nav(page, 'guard');
  const revoke = page.getByRole('button', { name: 'Revoke and lock' });
  if (!offered) {
    await expect(revoke, 'nothing to revoke: the button is not offered').toBeDisabled();
    // what the server answers when asked anyway (recorded for the lead, not asserted)
    const direct = await call(page, 'POST', '/v1/live-access/revoke', { reason: 'Stack suite: revoke with nothing unlocked' });
    note(t, 'POST /v1/live-access/revoke with nothing unlocked', `${direct.status} ${JSON.stringify(direct.json)}`);
    const after = await liveAccess(page);
    expect(after.live_ready, 'still locked').toBe(false);
    await reload(page, 'guard');
    await expect(lockedBanner(page)).toBeVisible();
    return;
  }

  const before = await activityMark(page);
  await expect(revoke).toBeEnabled();
  const mark = await toastMark(page);
  const [res] = await Promise.all([response(page, 'POST', /^\/v1\/live-access\/revoke$/), revoke.click()]);
  const body = await res.json().catch(() => ({}));
  note(t, 'revoke answer', `${res.status()} ${JSON.stringify(body)}`);
  expect(res.ok(), `revokeLiveAccess answered ${res.status()}: ${body?.message}`).toBe(true);
  await expectToast(page, mark, 'Live authority revoked. The live book is locked.');
  const after = await liveAccess(page);
  note(t, 'live-access after revoke', JSON.stringify({ revoked_at: after.revoked_at, revocable: after.revocable, blocked_reason: after.blocked_reason }));
  expect(after.revoked_at, 'the server records the revoke').toBeTruthy();
  expect(after.live_ready).toBe(false);
  await expect(revoke).toBeDisabled();
  await reload(page, 'guard');
  await expect(revoke).toBeDisabled();
  await expect(lockedBanner(page)).toBeVisible();
  await nav(page, 'golive');
  if (after.blocked_reason) await expect(page.locator('#main .notice.warn')).toHaveText(after.blocked_reason);
  await expectNewActivity(page, t, before);
});
