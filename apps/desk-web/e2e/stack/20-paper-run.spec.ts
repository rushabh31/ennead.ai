/**
 * Both phases. A recorded-session run started from the new-run dialog, watched through research (fixture model
 * provider: deterministic) to a decision in the Agent Room, then approved or declined. Each test drives its own run to
 * a terminal state so no open position or working order is left for another spec.
 */
import {
  accounts,
  activityMark,
  approvePaper,
  cell,
  closeDialog,
  declineButton,
  dialog,
  dialogTitle,
  expect,
  expectedReceipt,
  expectNewActivity,
  expectPaused,
  expectToast,
  get,
  nav,
  note,
  pauseWhen,
  playButton,
  reload,
  resume,
  rowsWith,
  SERVER_POLL,
  selectRun,
  setSpeed,
  startRecordedRun,
  susd,
  test,
  toastMark,
  TWO_DP,
  usd,
  waitRunStatus,
} from './stack';

const MONEY = ['entry_basis', 'exit_proceeds', 'gross_realized', 'broker_fees', 'broker_cash_change', 'llm_total', 'net_contribution'] as const;
/** the trade economics of the recorded session: equal to the fixture's golden receipt whatever the run */
const TRADE = ['entry_basis', 'exit_proceeds', 'gross_realized', 'broker_fees', 'broker_cash_change'] as const;

test('approve a paper decision: fill, position, stop, journal row, activity, then the receipt with server money', async ({ page }, t) => {
  test.setTimeout(300_000);
  const { paper } = await accounts(page);
  const before = await activityMark(page);
  await page.goto('/#desk');
  const run = await startRecordedRun(page, t);

  // research to a decision: the call card asks for the paper approval
  await waitRunStatus(page, run.displayId, 'Review ready', 150_000);
  const ask = page.getByRole('region', { name: 'Decision for you' });
  await expect(ask).toBeVisible();
  await expect(ask).toContainText('Your call · Portfolio planner asks');
  await expect(ask.locator('.terms')).toContainText(/Buy \d+ \S+ at up to \$[\d,]+\.\d{2}\?/);
  await expect(ask).toContainText('Paper account · ' );
  await expect(playButton(page)).toHaveText(/Waiting for your call/);
  note(t, 'proposal', (await ask.locator('.terms').innerText()).trim());

  // approve, then freeze the clock once the position is open so every screen can be read at one moment
  const paused = pauseWhen(page, run.displayId, 'Open', 90_000);
  await approvePaper(page);
  await expect(page.getByRole('region', { name: 'Decision for you' })).toHaveCount(0);
  const hit = await paused;
  expect(hit.clicked, `paused at Open (last seen "${hit.seen}")`).toBe(true);
  await expectPaused(page);
  await expect(page.locator('#roomLive')).toContainText(/You approved the paper order at \d{1,2}:\d{2} ET\./);

  // the journal row: the fill (average price), the position (held) and the stop (confirmed protected)
  const journal = await get(page, `/v1/accounts/${paper}/orders`);
  const item = journal.items.find((i: { run_id: string }) => i.run_id === run.runId);
  expect(item, 'the order journal lists the run').toBeTruthy();
  expect(item.status).toBe('Open');
  expect(item.shares_held).toBeGreaterThan(0);
  const kinds = (item.orders as { kind: string; order_type: string; state: string; filled_qty: number }[]).map((o) => `${o.kind}/${o.order_type}/${o.state}/${o.filled_qty}`);
  note(t, 'orders of the run', kinds.join(', '));
  expect(item.orders.some((o: { kind: string; order_type: string }) => o.kind === 'protective' && o.order_type === 'stop'), 'a protective stop order').toBe(true);
  // The stop is resized after the last entry fill and counts as protected only once the simulated venue confirms
  // the resize. Run 5 showed the simulator confirms it only when the clock moves: frozen at Open, the stop stays
  // replace_pending (16 confirmed of 40) for the whole pause, and is acknowledged within 0.1 s of resuming. So here,
  // paused, the desk must WANT every share protected, and the screen must show what is confirmed; full protection is
  // asserted once the clock runs again (below).
  note(t, 'protection at the moment the run turned Open (clock paused)', JSON.stringify({ protection: item.protection, orders: kinds }));
  expect(item.protection.desired_qty, 'the desk wants every held share protected').toBe(item.shares_held);
  expect(item.avg_entry_price).toMatch(TWO_DP);

  await nav(page, 'orders');
  const row = rowsWith(page, run.displayId);
  await expect(row).toHaveCount(1);
  await expect(cell(row, 'Order state')).toHaveText('Open');
  await expect(cell(row, 'Held')).toHaveText(String(item.shares_held));
  // The screen shows a confirmed protected quantity the server reported: the one read at the pause or one read after
  // the cell (the resize may be confirmed in between). Never more than held, never 0 once a stop is acknowledged.
  const runItem = async () => (await get(page, `/v1/accounts/${paper}/orders`)).items.find((i: { run_id: string }) => i.run_id === run.runId);
  await expect
    .poll(
      async () => {
        const shown = Number(((await cell(row, 'Protected').textContent()) ?? '').trim());
        const after = await runItem();
        const reported = [item.protection.confirmed_qty, after?.protection.confirmed_qty];
        const stopAcked = (after?.orders ?? []).some((o: { kind: string; state: string }) => o.kind === 'protective' && o.state !== 'submitting' && o.state !== 'ready');
        const ok = reported.includes(shown) && shown <= item.shares_held && (!stopAcked || shown > 0);
        return ok ? 'consistent' : `shown ${shown}, reported ${reported.join('/')}, held ${item.shares_held}, stop acknowledged ${stopAcked}`;
      },
      { timeout: 20_000, ...SERVER_POLL, message: 'the Protected cell shows a confirmed quantity the server reported' },
    )
    .toBe('consistent');
  await expect(cell(row, 'Avg price')).toHaveText(usd(item.avg_entry_price));
  await expect(row.getByRole('button', { name: 'Flatten' })).toBeVisible();
  await reload(page, 'orders');
  await expect(cell(rowsWith(page, run.displayId), 'Held')).toHaveText(String(item.shares_held));

  // Safety controls see the same position (Flatten position is offered)
  await nav(page, 'guard');
  await expect(page.getByRole('button', { name: 'Flatten position' })).toBeEnabled();

  // the activity of the run is logged and shown
  await expectNewActivity(page, t, before, /proposal ready for review/);

  // back to the run: let it close at 4x and read the receipt
  await nav(page, 'room');
  await selectRun(page, run.displayId);
  await expectPaused(page);
  await expect(page.locator('#roomLive .runhead')).toContainText(String(item.shares_held));
  await resume(page);
  // with the clock running the resize is confirmed: every held share is protected. A second tab watches Positions &
  // orders so this one stays in the Room (it opens the receipt when the run closes).
  const view = await page.context().newPage();
  try {
    await view.goto('/#orders');
    await expect(view.locator('#main h1').first()).toBeVisible();
    const vrow = view.locator('#main table tbody tr').filter({ hasText: run.displayId });
    await expect
      .poll(
        async () => {
          const held = ((await vrow.locator('td[data-label="Held"]').textContent()) ?? '').trim();
          const prot = ((await vrow.locator('td[data-label="Protected"]').textContent()) ?? '').trim();
          return held !== '' && held !== '0' && held === prot ? 'every held share protected' : `held ${held}, protected ${prot}`;
        },
        { timeout: 20_000, message: 'the stop protects every held share once the clock runs' },
      )
      .toBe('every held share protected');
  } finally {
    await view.close();
  }
  await setSpeed(page, 4);
  await waitRunStatus(page, run.displayId, 'Closed', 90_000);
  // a run that closes in front of you opens its receipt
  await expect(dialog(page)).toBeVisible({ timeout: 20_000 });
  await expect(dialogTitle(page)).toHaveText(run.displayId + ' · Closed');

  // Right after the close the receipt is a provisional revision: the outcome reviewer runs after the close and its
  // model charge arrives with the next, final revision (spec "Trace receipts": a receipt can be provisional while a
  // model invoice is pending). The golden numbers are the final ones (fixtures/earnings-session/session.json
  // expected_receipt). A person must see that the first figure is not final, and the screens must follow the final
  // revision without a reload.
  const golden = expectedReceipt();
  const d = dialog(page);
  const first = await get(page, `/v1/runs/${run.runId}/receipt`);
  note(t, 'receipt right after Closed (server)', `status=${first.status} ` + MONEY.map((k) => `${k}=${first[k]}`).join(' '));
  if (first.status !== 'final') {
    await expect.soft(d, 'the open receipt says it is provisional while it is').toContainText(/provisional/i);
    // a second tab looks at the rows while this one keeps the receipt open
    const view = await page.context().newPage();
    try {
      await view.goto('/#orders');
      await expect(view.locator('#main h1').first()).toBeVisible();
      const orderRow = view.locator('#main table tbody tr').filter({ hasText: run.displayId });
      await expect(orderRow).toHaveCount(1);
      if ((await get(page, `/v1/runs/${run.runId}/receipt`)).status !== 'final')
        await expect.soft(orderRow, 'the Positions & orders row says the receipt is provisional').toContainText(/provisional/i);
      await view.evaluate(() => (location.hash = 'receipts'));
      await expect(view.locator('#main h1').first()).toContainText('receipts');
      const receiptRow = view.locator('#main table tbody tr').filter({ hasText: run.displayId });
      await expect(receiptRow).toHaveCount(1);
      const listed = ((await get(page, `/v1/accounts/${paper}/receipts`)).items as { run_id: string; receipt_status?: string; net_contribution?: string }[]).find(
        (x) => x.run_id === run.runId,
      );
      note(t, 'archive row while the dialog is open (server)', JSON.stringify(listed));
      if (listed?.receipt_status === 'provisional')
        await expect.soft(receiptRow, 'the Trade receipts row says the receipt is provisional').toContainText(/provisional/i);
      // the row follows the final revision without a reload
      await expect
        .soft(receiptRow.locator('td[data-label="Net contribution"]'), 'the Trade receipts row updates to the final net contribution without a reload')
        .toHaveText(susd(golden.net_contribution), { timeout: 60_000 });
    } finally {
      await view.close();
    }
  } else note(t, 'provisional window', 'the receipt was already final at the first read: the provisional display could not be observed in this run');
  // the open dialog follows the final revision without a reload
  await expect
    .soft(d.locator('.receipt-tot'), 'the open receipt updates to the final net contribution without a reload')
    .toContainText(susd(golden.net_contribution), { timeout: 60_000 });

  let receipt: Record<string, any> = first;
  await expect
    .poll(async () => (receipt = await get(page, `/v1/runs/${run.runId}/receipt`)).status, { timeout: 60_000, ...SERVER_POLL, message: 'the receipt turns final' })
    .toBe('final');
  note(t, 'final receipt (server)', `revision=${receipt.revision} ` + MONEY.map((k) => `${k}=${receipt[k]}`).join(' '));
  for (const k of MONEY) expect(receipt[k], `receipt.${k} is a 2 dp string`).toMatch(TWO_DP);
  for (const k of [...TRADE, 'llm_total', 'net_contribution'] as const)
    expect(receipt[k], `final receipt.${k} equals the fixture's expected_receipt`).toBe(golden[k]);
  expect(receipt.open_quantity).toBe(0);

  // the receipt as the person reads it once final (reopened from the archive, so it is the final revision)
  await closeDialog(page);
  await nav(page, 'receipts');
  const archived = rowsWith(page, run.displayId);
  await expect(archived).toHaveCount(1);
  await expect(cell(archived, 'Disposition')).toHaveText('Closed');
  await expect(cell(archived, 'Broker cash change')).toHaveText(susd(receipt.broker_cash_change));
  await expect(cell(archived, 'Net contribution')).toHaveText(susd(receipt.net_contribution));
  await expect(archived).not.toContainText(/provisional/i);
  await reload(page, 'receipts');
  await rowsWith(page, run.displayId).getByRole('button', { name: 'Open receipt' }).click();
  await expect(dialogTitle(page)).toHaveText(run.displayId + ' · Closed');
  await expect(d.locator('.receipt-tot')).toContainText(susd(receipt.broker_cash_change));
  await expect(d.locator('.receipt-tot')).toContainText(susd(receipt.net_contribution));
  await expect(d.locator('.row').filter({ hasText: 'Entry basis' })).toContainText(usd(receipt.entry_basis));
  await expect(d.locator('.row').filter({ hasText: 'Exit proceeds' })).toContainText(usd(receipt.exit_proceeds));
  await expect(d.locator('.row').filter({ hasText: 'Gross realized gain' })).toContainText(susd(receipt.gross_realized));
  await expect(d.locator('.row').filter({ hasText: 'Broker fees' })).toContainText(usd(receipt.broker_fees));
  await expect(d.locator('.row').filter({ hasText: 'Model costs' })).toContainText(usd(receipt.llm_total));
  await expect(d).toContainText(receipt.unique_executions + ' unique fills');
  await expect(d).toContainText('0 shares held');
  await expect(d).not.toContainText(/provisional/i);
  await closeDialog(page);

  // the journal keeps the closed row with nothing held
  await nav(page, 'orders');
  await expect(cell(rowsWith(page, run.displayId), 'Order state')).toHaveText('Closed');
  await expect(cell(rowsWith(page, run.displayId), 'Held')).toHaveText('0');
});

test('decline a paper decision: nothing is sent and the decline is kept as a receipt', async ({ page }, t) => {
  test.setTimeout(240_000);
  const { paper } = await accounts(page);
  await page.goto('/#desk');
  const run = await startRecordedRun(page, t);
  await waitRunStatus(page, run.displayId, 'Review ready', 150_000);
  const before = await activityMark(page);

  const mark = await toastMark(page);
  const [res] = await Promise.all([
    page.waitForResponse((r) => r.request().method() === 'POST' && /^\/v1\/decisions\/[^/]+\/decline$/.test(new URL(r.url()).pathname)),
    declineButton(page).click(),
  ]);
  expect(res.ok(), `declineDecision answered ${res.status()}`).toBe(true);
  await expectToast(page, mark, 'Declined · no order was sent');
  await waitRunStatus(page, run.displayId, 'Declined', 60_000);
  await closeDialog(page);
  await expect(page.locator('#roomLive')).toContainText(/You declined at \d{1,2}:\d{2} ET\. No order was sent\./);

  // no order exists for the run
  const journal = await get(page, `/v1/accounts/${paper}/orders`);
  const item = journal.items.find((i: { run_id: string }) => i.run_id === run.runId);
  expect(item?.orders ?? [], 'no order for a declined proposal').toEqual([]);
  await nav(page, 'orders');
  await expect(rowsWith(page, run.displayId)).toHaveCount(0);

  // the receipt archive keeps the decline
  await nav(page, 'receipts');
  const row = rowsWith(page, run.displayId);
  await expect(row).toHaveCount(1);
  await expect(cell(row, 'Disposition')).toHaveText('Declined');
  await reload(page, 'receipts');
  await rowsWith(page, run.displayId).getByRole('button', { name: 'Open receipt' }).click();
  await expect(dialogTitle(page)).toHaveText(run.displayId + ' · Declined');
  await expect(dialog(page).locator('.row').filter({ hasText: 'Shares ordered' })).toContainText('0');
  const receipt = await get(page, `/v1/runs/${run.runId}/receipt`);
  expect(receipt.receipt_kind).toBe('declined');
  expect(receipt.llm_total).toMatch(TWO_DP);
  await expect(dialog(page).locator('.row').filter({ hasText: 'Research cost kept with the run' })).toContainText(usd(receipt.llm_total));
  await closeDialog(page);

  await expectNewActivity(page, t, before);
});
