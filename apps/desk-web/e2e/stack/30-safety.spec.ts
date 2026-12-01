/**
 * Both phases. Safety controls on the paper book: pause and resume entries (the server requires a reason), cancel a
 * working order, flatten (preview, then flatten) and the automatic guard switches. Every change is put back.
 */
import {
  accounts,
  activityMark,
  approvePaper,
  call,
  cell,
  closeDialog,
  dialog,
  dialogTitle,
  expect,
  expectNewActivity,
  expectPaused,
  expectToast,
  get,
  idem,
  nav,
  note,
  open,
  pauseWhen,
  reload,
  response,
  resume,
  rowsWith,
  selectRun,
  setBook,
  setSpeed,
  startRecordedRun,
  test,
  TERMINAL,
  toastMark,
  waitRunStatus,
  apiSession,
  findDeskItem,
  deskQueueItem,
  deskQueueTexts,
  expectClosedState,
  playButton,
  SERVER_POLL,
} from './stack';

const pauseAll = (page: import('@playwright/test').Page) => page.getByRole('button', { name: /^(Pause all entries|Resume entries)$/ });

test.afterAll(async ({ playwright }) => {
  // never leave the paper book paused for the next spec
  const api = await apiSession(playwright);
  try {
    const { paper } = await accounts(api);
    const journal = await get(api, `/v1/accounts/${paper}/orders`);
    if (journal.account.paused) await call(api, 'POST', `/v1/accounts/${paper}/resume`, { reason: 'Stack suite clean-up' }, idem());
  } finally {
    await api.dispose();
  }
});

test('pause and resume all entries: the reason is required, every screen shows it, a reload keeps it', async ({ page }, t) => {
  const { paper } = await accounts(page);
  // the server refuses a pause without a reason (the UI always sends one)
  const bare = await call(page, 'POST', `/v1/accounts/${paper}/pause`, {}, idem());
  note(t, 'pause without a reason', `${bare.status} ${JSON.stringify(bare.json)}`);
  expect(bare.status, 'pause without a reason is refused').toBeGreaterThanOrEqual(400);
  expect(bare.status).toBeLessThan(500);
  expect((await get(page, `/v1/accounts/${paper}/orders`)).account.paused, 'the refused pause changed nothing').toBe(false);

  const before = await activityMark(page);
  await open(page, 'guard');
  await expect(pauseAll(page)).toHaveText('Pause all entries');
  let mark = await toastMark(page);
  const [paused] = await Promise.all([response(page, 'POST', /^\/v1\/accounts\/[^/]+\/pause$/), pauseAll(page).click()]);
  expect(paused.ok(), `pauseAccount answered ${paused.status()}`).toBe(true);
  const sent = paused.request().postDataJSON();
  expect(typeof sent.reason === 'string' && sent.reason.length > 0, 'the UI sends a reason').toBe(true);
  await expectToast(page, mark, 'New entries paused. Open positions keep their protection.');
  await expect(pauseAll(page)).toHaveText('Resume entries');

  // the mandates and the desk show every mandate of the book paused
  await nav(page, 'mandates');
  const tiles = page.locator('#main .tiles > section.card');
  await expect(tiles.first()).toBeVisible();
  for (const tile of await tiles.all()) {
    await expect(tile.locator('.pill').first()).toHaveText('Paused');
    await expect(tile.getByRole('button', { name: 'Resume entries' })).toBeVisible();
  }
  // v8: the Desk raises it in "Needs you" (attention item entries_paused, rulings §14; B-desk §3.3 copy)
  await nav(page, 'desk');
  await findDeskItem(page, 'A mandate is paused', 'New entries are paused on “All mandates”');
  await expect(deskQueueItem(page).getByRole('button', { name: 'Resume entries' })).toBeVisible();
  await reload(page, 'desk');
  await findDeskItem(page, 'A mandate is paused', 'New entries are paused on “All mandates”');
  await nav(page, 'guard');
  await expect(pauseAll(page)).toHaveText('Resume entries');

  mark = await toastMark(page);
  const [resumed] = await Promise.all([response(page, 'POST', /^\/v1\/accounts\/[^/]+\/resume$/), pauseAll(page).click()]);
  expect(resumed.ok(), `resumeAccount answered ${resumed.status()}`).toBe(true);
  await expectToast(page, mark, 'Entries resumed');
  await expect(pauseAll(page)).toHaveText('Pause all entries');
  expect((await get(page, `/v1/accounts/${paper}/orders`)).account.paused).toBe(false);
  await nav(page, 'mandates');
  await expect(page.locator('#main .tiles > section.card').first().locator('.pill').first()).toHaveText('Active');
  // the Desk no longer raises it
  await nav(page, 'desk');
  await expect(deskQueueItem(page).or(page.locator('#main section.card.clear'))).toBeVisible();
  // the Desk follows within its ~15 s pace when no event announces the resume
  await expect
    .poll(async () => (await deskQueueTexts(page)).filter((x) => x.includes('New entries are paused on “All mandates”')).length, {
      timeout: 20_000,
      message: 'no queue item for the paused book',
    })
    .toBe(0);

  await expectNewActivity(page, t, before);
});

test('cancel a working order from Safety controls, then let the run finish', async ({ page }, t) => {
  test.setTimeout(240_000);
  const { paper } = await accounts(page);
  await page.goto('/#desk');
  const run = await startRecordedRun(page, t);
  await waitRunStatus(page, run.displayId, 'Review ready', 150_000);

  // the entry is "Accepted" (working, unfilled) for one bar: freeze the clock right there
  const paused = pauseWhen(page, run.displayId, 'Accepted', 30_000);
  await approvePaper(page);
  const hit = await paused;
  note(t, 'pause at Accepted', JSON.stringify(hit));
  expect(hit.clicked, `froze the run while its entry was working (last seen "${hit.seen}")`).toBe(true);
  await expectPaused(page);
  const journal = await get(page, `/v1/accounts/${paper}/orders`);
  const item = journal.items.find((i: { run_id: string }) => i.run_id === run.runId);
  note(t, 'journal at pause', JSON.stringify({ status: item?.status, orders: item?.orders?.map((o: any) => `${o.kind}/${o.state}/${o.leaves_qty}`) }));
  expect(item?.status, 'the journal says the entry is working').toBe('Accepted');

  await nav(page, 'orders');
  await expect(cell(rowsWith(page, run.displayId), 'Order state')).toHaveText('Accepted');
  const before = await activityMark(page);
  await nav(page, 'guard');
  const cancel = page.getByRole('button', { name: 'Cancel working order' });
  await expect(cancel).toBeEnabled();
  const mark = await toastMark(page);
  const [res] = await Promise.all([response(page, 'POST', /^\/v1\/accounts\/[^/]+\/orders\/cancel-working$/), cancel.click()]);
  const body = await res.json().catch(() => ({}));
  note(t, 'cancel-working answer', `${res.status()} ${JSON.stringify(body)}`);
  expect(res.ok(), `cancelWorkingOrders answered ${res.status()}: ${body?.message}`).toBe(true);
  await expectToast(page, mark, 'Working order cancelled');

  // nothing is left working at the gateway
  await expect
    .poll(async () => {
      const j = await get(page, `/v1/accounts/${paper}/orders`);
      const it = j.items.find((i: { run_id: string }) => i.run_id === run.runId);
      return (it?.orders ?? []).filter((o: { kind: string; leaves_qty: number; cancelable: boolean }) => o.kind === 'entry' && o.leaves_qty > 0 && o.cancelable).length;
    }, { timeout: 20_000, ...SERVER_POLL, message: 'no cancelable entry with shares left' })
    .toBe(0);
  const afterCancel = (await get(page, `/v1/accounts/${paper}/orders`)).items.find((i: { run_id: string }) => i.run_id === run.runId);
  note(t, 'journal after cancel (clock still paused)', JSON.stringify({ status: afterCancel?.status, orders: afterCancel?.orders?.map((o: any) => `${o.kind}/${o.state}/${o.leaves_qty}`) }));
  // nothing is working any more, so the control is no longer offered
  await expect(cancel).toBeDisabled({ timeout: 20_000 });
  await expectNewActivity(page, t, before);

  // a run whose only entry was cancelled before any fill ends at once (first run: Abstained, with the clock still
  // paused); otherwise let it finish so nothing is left for the next spec
  await nav(page, 'room');
  await selectRun(page, run.displayId);
  await expect(playButton(page)).toHaveText(/Stream live|Continue|Replay the trade/);
  if (!/Replay the trade/.test(await playButton(page).innerText())) {
    await resume(page);
    await setSpeed(page, 4);
  }
  const end = await waitRunStatus(page, run.displayId, TERMINAL, 90_000);
  note(t, 'run ended', end);
  await nav(page, 'orders');
  await expect(rowsWith(page, run.displayId).filter({ hasText: 'Accepted' })).toHaveCount(0);
});

test('flatten: the preview shows the server plan, flatten sells the position and the run closes with a receipt', async ({ page }, t) => {
  test.setTimeout(240_000);
  const { paper } = await accounts(page);
  await page.goto('/#desk');
  const run = await startRecordedRun(page, t);
  await waitRunStatus(page, run.displayId, 'Review ready', 150_000);
  const paused = pauseWhen(page, run.displayId, 'Open', 90_000);
  await approvePaper(page);
  const hit = await paused;
  expect(hit.clicked, `paused at Open (last seen "${hit.seen}")`).toBe(true);
  const held = (await get(page, `/v1/accounts/${paper}/orders`)).items.find((i: { run_id: string }) => i.run_id === run.runId).shares_held;
  expect(held).toBeGreaterThan(0);

  await nav(page, 'orders');
  const row = rowsWith(page, run.displayId);
  const [preview] = await Promise.all([response(page, 'POST', /^\/v1\/accounts\/[^/]+\/flatten\/preview$/), row.getByRole('button', { name: 'Flatten' }).click()]);
  expect(preview.ok(), `previewFlatten answered ${preview.status()}`).toBe(true);
  const plan = await preview.json();
  note(t, 'flatten plan', JSON.stringify({ lines: plan.lines, blocked: plan.blocked_reasons, session: plan.market_session, price: plan.estimated_price }));
  await expect(dialogTitle(page)).toHaveText(/^Flatten .+ position$/);
  const d = dialog(page);
  await expect(d.locator('.row').filter({ hasText: 'Shares to sell' }).first()).toContainText(String(plan.lines[0].sell_qty));
  expect(plan.lines[0].sell_qty).toBe(held);
  expect(plan.blocked_reasons).toEqual([]);
  // "Keep position" changes nothing
  await d.getByRole('button', { name: 'Keep position' }).click();
  await expect(d).toBeHidden();
  await expect(cell(rowsWith(page, run.displayId), 'Held')).toHaveText(String(held));

  await rowsWith(page, run.displayId).getByRole('button', { name: 'Flatten' }).click();
  await expect(d.getByRole('button', { name: 'Flatten now' })).toBeEnabled();
  const [done] = await Promise.all([response(page, 'POST', /^\/v1\/accounts\/[^/]+\/flatten$/), d.getByRole('button', { name: 'Flatten now' }).click()]);
  const answer = await done.json().catch(() => ({}));
  note(t, 'flatten answer', `${done.status()} ${JSON.stringify(answer)}`);
  expect(done.ok(), `executeFlatten answered ${done.status()}: ${answer?.message}`).toBe(true);
  // the dialog turns into the run's receipt; the run is still paused, so its receipt may not exist yet
  await expect(dialogTitle(page)).toHaveText(run.displayId + ' · Closed');
  await expect(d.locator('#dialogBody .notice, #dialogBody .receipt-tot, #dialogBody .row').first()).toBeVisible({ timeout: 15_000 });
  note(t, 'receipt dialog right after flatten (clock paused)', (await d.locator('#dialogBody').innerText()).replace(/\s+/g, ' ').slice(0, 300));
  await closeDialog(page);

  // the sell fills on the next bar: run the clock
  await nav(page, 'room');
  await selectRun(page, run.displayId);
  await resume(page);
  await waitRunStatus(page, run.displayId, 'Closed', 90_000);
  await expect(page.locator('#roomLive')).toContainText(/You flattened the position at \d{1,2}:\d{2} ET\./);
  await expect(dialogTitle(page)).toHaveText(run.displayId + ' · Closed', { timeout: 20_000 });
  await expect(dialog(page).locator('.receipt-tot')).toBeVisible();
  await expect(dialog(page).locator('table tbody tr').filter({ hasText: 'Sell' }).first()).toBeVisible();
  await closeDialog(page);
  const receipt = await get(page, `/v1/runs/${run.runId}/receipt`);
  expect(receipt.open_quantity).toBe(0);

  await nav(page, 'orders');
  await expectClosedState(page, cell(rowsWith(page, run.displayId), 'Order state'), run.runId);
  await expect(cell(rowsWith(page, run.displayId), 'Held')).toHaveText('0');
  await nav(page, 'receipts');
  await expectClosedState(page, cell(rowsWith(page, run.displayId), 'Disposition'), run.runId);
});

test('automatic guard switches: a flip is saved, survives a reload and is put back', async ({ page }, t) => {
  const { paper } = await accounts(page);
  const original = await get(page, `/v1/accounts/${paper}/guards`);
  note(t, 'paper guards', JSON.stringify(original));
  await open(page, 'guard');
  const sw = page.getByRole('switch', { name: 'A required agent times out' });
  const start = (await sw.getAttribute('aria-checked')) === 'true';
  expect(start).toBe(original.agent_timeout);
  const before = await activityMark(page);
  try {
    const [res] = await Promise.all([response(page, 'PUT', /^\/v1\/accounts\/[^/]+\/guards$/), sw.click()]);
    expect(res.ok(), `putAccountGuards answered ${res.status()}`).toBe(true);
    await expect(sw).toHaveAttribute('aria-checked', String(!start));
    await reload(page, 'guard');
    await expect(sw).toHaveAttribute('aria-checked', String(!start));
    expect((await get(page, `/v1/accounts/${paper}/guards`)).agent_timeout).toBe(!start);
    await expectNewActivity(page, t, before);
    await nav(page, 'guard');
  } finally {
    if ((await get(page, `/v1/accounts/${paper}/guards`)).agent_timeout !== start) {
      if (!page.url().endsWith('#guard')) await open(page, 'guard');
      const [res] = await Promise.all([response(page, 'PUT', /^\/v1\/accounts\/[^/]+\/guards$/), sw.click()]);
      expect(res.ok()).toBe(true);
    }
  }
  await expect(sw).toHaveAttribute('aria-checked', String(start));
});

test('in the live book the guards the server holds on cannot be switched off', async ({ page }, t) => {
  const { live } = await accounts(page);
  await open(page, 'guard');
  await setBook(page, 'Live');
  await expect(page.locator('#main .pagehead p')).toContainText('acting on the live book');
  note(t, 'live guards', JSON.stringify(await get(page, `/v1/accounts/${live}/guards`)));
  for (const name of ['Market data older than 5 seconds', 'Shares held without a confirmed stop', 'Live authority expires'])
    await expect(page.getByRole('switch', { name })).toBeDisabled();
  for (const name of ['Daily loss ceiling reached', 'A required agent times out']) await expect(page.getByRole('switch', { name })).toBeEnabled();
  // nothing to cancel or flatten in a book that cannot trade
  await expect(page.getByRole('button', { name: 'Cancel working order' })).toBeDisabled();
  await expect(page.getByRole('button', { name: 'Flatten position' })).toBeDisabled();
});
