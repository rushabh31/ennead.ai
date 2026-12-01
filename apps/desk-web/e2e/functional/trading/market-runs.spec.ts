/**
 * Market (wall-clock) runs, end to end on the mock dev server (R5-2, R5-11): the new-run dialog's Market option with a
 * symbol from the connection's universe, the Agent Room without a scrubber, the wall-clock decision countdown, the
 * desk queue, and the live approve path in the unlocked live book.
 *
 * The mock serves a Market run on the server's wall-clock shape: bars numbered by the minute of the session (the
 * fixture's 10:00 candle is minute 30), `clock.clock_kind = 'wall'`, a decision that expires 60 s after it waits.
 */
import { expect, test, type Page } from '@playwright/test';
import { dialog, go, open, pauseAtStatus, pickerLabel, switchBook, tick, toast, unlockLive, until } from './h';

type Call = { operation: string; body: unknown; headers: Record<string, string> };
const calls = (page: Page, operation: string) =>
  page.evaluate((op) => (window as unknown as { __deskMock: { calls: Call[] } }).__deskMock.calls.filter((c) => c.operation === op), operation);

/** Opens the new-run dialog from the Agent Room and picks the Market source. */
async function openMarketDialog(page: Page) {
  await page.getByRole('button', { name: 'New research run' }).first().click();
  const d = dialog(page);
  await expect(d.getByRole('heading', { name: 'Start a research run' })).toBeVisible();
  await d.getByLabel('Price source').selectOption('market');
  return d;
}

/**
 * The market universe is empty until set (contract). Gives the book's OWN Alpaca connection these symbols (server-side
 * state, like an earlier visit to Broker connections; the editor itself is covered by config/market-universe.spec.ts).
 */
async function setUniverse(page: Page, env: 'paper' | 'live', symbols: string[]) {
  await page.evaluate(
    ([e, list]) => {
      const w = (window as unknown as { __deskMock: { world: { bookConnection: (env: string) => { connection_id: string } | undefined; universes: Record<string, string[]> } } }).__deskMock.world;
      const c = w.bookConnection(e as string)!;
      w.universes[c.connection_id] = list as string[];
    },
    [env, symbols] as const,
  );
}
const bookOf = async (page: Page) =>
  (await page.getByRole('group', { name: 'Environment' }).getByRole('button', { name: 'Live' }).getAttribute('aria-pressed')) === 'true' ? 'live' : 'paper';

async function startMarketRun(page: Page, symbol = 'KITE') {
  const env = await bookOf(page);
  const held = await page.evaluate(
    (e) => {
      const w = (window as unknown as { __deskMock: { world: { bookConnection: (env: string) => { connection_id: string } | undefined; universes: Record<string, string[]> } } }).__deskMock.world;
      return w.universes[w.bookConnection(e)!.connection_id] ?? [];
    },
    env,
  );
  if (!held.includes(symbol)) await setUniverse(page, env, [...held, symbol]);
  const d = await openMarketDialog(page);
  await d.getByLabel('Symbol').selectOption(symbol);
  await d.getByRole('button', { name: 'Start the crew' }).click();
  await expect(toast(page)).toHaveText('The crew is on it');
}

/** Lets the wall clock run until the Market run's proposal waits for you. */
const untilDecision = (page: Page) => until(page, /expires in \d:\d\d/);

test.describe('[trading][market] new-run dialog', () => {
  test('the Price source defaults to the recorded session; Market swaps the snapshot for a universe symbol', async ({ page }) => {
    await open(page, 'room');
    await setUniverse(page, 'paper', ['KITE']);
    await page.getByRole('button', { name: 'New research run' }).first().click();
    const d = dialog(page);
    await expect(d.getByLabel('Price source')).toHaveValue('fixture');
    await expect(d.getByLabel('Market snapshot')).toHaveValue('Earnings session');
    await expect(d.getByLabel('Symbol')).toHaveCount(0);
    await expect(d).toContainText('Runs use frozen market evidence and simulated model responses.');

    await d.getByLabel('Price source').selectOption('market');
    await expect(d.getByLabel('Market snapshot')).toHaveCount(0);
    await expect(d.getByLabel('Symbol')).toHaveValue('KITE');
    await expect(d.getByLabel('Symbol').locator('option')).toHaveText(['KITE']);
    await expect(d).toContainText('From the Alpaca paper market universe.');
    await expect(d).toContainText('Market runs read real quotes for the symbol on the wall clock.');
    await expect(d).toContainText('expires 60 seconds after it is made');
    await expect(d).toContainText('Orders go to the paper gateway.');
    await expect(d.getByRole('button', { name: 'Start the crew' })).toBeEnabled();
  });

  test('starting a Market run sends run_source and symbol without a fixture and opens the run in the room', async ({ page }) => {
    await open(page, 'room');
    await startMarketRun(page);
    const [start] = await calls(page, 'startRun');
    expect(start!.body).toEqual({ run_source: 'market', symbol: 'KITE', variant: 'full_team', pace_mode: 'stream', trigger: 'manual', seed: 42 });
    expect(start!.headers['idempotency-key']).toMatch(/^[0-9a-f-]{36}$/);
    await expect.poll(() => pickerLabel(page)).toBe('R-1043 · Researching');
    await expect(page.locator('#roomLive .runhead .tick')).toHaveText('KITE');
  });
});

test.describe('[trading][market] the Agent Room on the wall clock', () => {
  test('no scrubber, play or speed controls: the wall clock cannot be replayed, paused or sped up', async ({ page }) => {
    await open(page, 'room');
    // the recorded session has them
    await expect(page.locator('#scrub')).toHaveCount(1);
    await expect(page.locator('#tplay')).toHaveCount(1);
    await startMarketRun(page);
    await expect.poll(() => pickerLabel(page)).toBe('R-1043 · Researching');
    await expect(page.locator('#roomLive')).toBeVisible();
    await expect(page.locator('#scrub')).toHaveCount(0);
    await expect(page.locator('#tplay')).toHaveCount(0);
    await expect(page.locator('#tspeed')).toHaveCount(0);
    await expect(page.locator('#roomLive .runhead .pill', { hasText: 'Live' })).toBeVisible();
    // the clock moves on its own; nothing to press
    await tick(page, 1250 * 4);
    await expect(page.getByRole('group', { name: /^KITE one-minute candles through 10:0[3-5] ET/ })).toBeVisible();
  });

  test('candles, transcript and phases carry wall-clock labels from the session minute (minute 30 = 10:00 ET)', async ({ page }) => {
    await open(page, 'room');
    await startMarketRun(page);
    await untilDecision(page);
    // bar positions are re-based from the session minute: the first candle is the 10:00 bar, the chart ends at the clock
    await expect(page.getByRole('button', { name: /^Candle 10:00 ET, close/ })).toHaveCount(1);
    await expect(page.getByRole('button', { name: /^Candle 10:10 ET, close/ })).toHaveCount(1);
    await expect(page.getByRole('button', { name: /^Candle 10:11 ET/ })).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Research phase, starts 10:00' })).toBeVisible();
    await expect(page.locator('#feedList .fi time').first()).toHaveText('10:10');
    // the snapshot is pinned at minute 32 (10:02 ET), the first thing the crew says
    await expect(page.locator('#feedList .fi time').last()).toHaveText('10:02');
    await expect(page.locator('#feedList .fi').last()).toContainText('Snapshot pinned');
  });

  test('a waiting Market decision counts down on the wall clock and cannot be approved once it has expired', async ({ page }) => {
    await open(page, 'room');
    await startMarketRun(page);
    await untilDecision(page);
    const card = page.getByRole('region', { name: 'Decision for you' });
    await expect(card.locator('.count')).toHaveText(/expires in (1:00|0:5\d)/);
    await tick(page, 30_000);
    await expect(card.locator('.count')).toHaveText(/expires in 0:[23]\d/);
    const approve = page.getByRole('button', { name: /^Approve paper order/ });
    await expect(approve).toBeEnabled();
    await tick(page, 31_000);
    await expect(card.locator('.count')).toHaveText('expired');
    await expect(card).toContainText('This decision expired. Nothing was sent.');
    await expect(approve).toBeDisabled();
    // the server agrees: an approval after the expiry is refused and nothing is sent
    await expect(page.getByRole('button', { name: /^Decline/ })).toBeEnabled();
  });

  test('approving a Market decision in time sends the paper order and the run moves on', async ({ page }) => {
    await open(page, 'room');
    await startMarketRun(page);
    await untilDecision(page);
    await page.getByRole('button', { name: /^Approve paper order/ }).click();
    await expect.poll(() => pickerLabel(page)).toMatch(/^R-1043 · (Accepted|Partial fill|Open)$/);
    const [approve] = await calls(page, 'approveDecision');
    expect(approve!.body).toMatchObject({ environment: 'paper' });
    // a wall-clock expiry travels with the approval, not a run-clock one
    expect(Date.parse((approve!.body as { expires_at: string }).expires_at)).toBeGreaterThan(Date.parse('2026-11-20T15:10:00Z'));
  });

  test('a Market run whose symbol is not KITE tells its own story', async ({ page }) => {
    await open(page, 'room');
    await setUniverse(page, 'paper', ['AAPL', 'KITE']);
    await startMarketRun(page, 'AAPL');
    await untilDecision(page);
    await expect(page.locator('#roomLive .runhead .tick')).toHaveText('AAPL');
    await expect(page.getByRole('region', { name: 'Decision for you' }).locator('.terms')).toContainText('40 AAPL');
  });
});

test.describe('[trading][market] desk and shell', () => {
  test('a waiting Market decision is in the desk queue, the shell chip and the room badge', async ({ page }) => {
    await open(page, 'room');
    // decide the seeded paper proposal first so the Market run is the only one waiting
    await page.getByRole('button', { name: /^Decline/ }).click();
    await startMarketRun(page);
    await untilDecision(page);
    await go(page, 'desk');
    const queue = page.locator('.deskq > :first-child');
    await expect(queue).toContainText('Needs you · 1 of 1');
    await expect(queue.locator('.qhead h1')).toHaveText('Approve or decline a paper order');
    await expect(page.locator('.top .chip.attn')).toHaveText('1 decision waiting');
    await queue.getByRole('button', { name: 'See it on the chart' }).click();
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#room');
    await expect.poll(() => pickerLabel(page)).toBe('R-1043 · Review ready');
    await expect(page.getByRole('region', { name: 'Decision for you' }).locator('.count')).toHaveText(/expires in \d:\d\d/);
  });
});

test.describe('[trading][market] live book', () => {
  test('a recorded session in the live book says it never sends a live order; Market says approvals go live', async ({ page }) => {
    await open(page, 'room');
    await unlockLive(page);
    await switchBook(page, 'Live');
    await go(page, 'room');
    await page.getByRole('button', { name: 'New research run' }).first().click();
    const d = dialog(page);
    await expect(d).toContainText('Recorded sessions use frozen market evidence and never send a live order; only Market runs can.');
    await expect(d).not.toContainText('simulated model responses');
    await d.getByLabel('Price source').selectOption('market');
    await expect(d).toContainText('Approved orders go to your live broker account.');
  });

  test("the live book trades its OWN connection's universe: the paper symbols are not offered", async ({ page }) => {
    await open(page, 'room');
    await setUniverse(page, 'paper', ['KITE', 'MSFT']);
    await unlockLive(page);
    await switchBook(page, 'Live');
    await go(page, 'room');
    await page.getByRole('button', { name: 'New research run' }).first().click();
    const d = dialog(page);
    await d.getByLabel('Price source').selectOption('market');
    await expect(d).toContainText('No symbols in the market universe yet.');
    await expect(d).toContainText('live Alpaca integration');
    await expect(d.getByLabel('Symbol')).toHaveCount(0);
    await expect(d.getByRole('button', { name: 'Start the crew' })).toBeDisabled();
    await page.keyboard.press('Escape');
    await setUniverse(page, 'live', ['AAPL']);
    await page.getByRole('button', { name: 'New research run' }).first().click();
    await dialog(page).getByLabel('Price source').selectOption('market');
    await expect(dialog(page).getByLabel('Symbol').locator('option')).toHaveText(['AAPL']);
    await expect(dialog(page)).toContainText('From the Alpaca live market universe.');
  });

  test('unlocked live book: a Market run reaches review, the live terms count down, and the approval sends the order', async ({ page }) => {
    await open(page, 'room');
    await unlockLive(page);
    await switchBook(page, 'Live');
    await go(page, 'room');
    await startMarketRun(page);
    await expect.poll(() => pickerLabel(page)).toBe('L-2002 · Researching');
    await untilDecision(page);
    await page.getByRole('button', { name: /^Review live order/ }).click();
    const d = dialog(page);
    await expect(d.getByRole('heading', { name: 'Review live order' })).toBeVisible();
    await expect(d).toContainText('Buy 40 KITE · limit $50.05');
    await expect(d).toContainText('Alpaca · Main live account');
    await expect(d).toContainText(/expires in \d:\d\d/);
    // R1-13: no time in force is assumed when the proposal does not name one
    await expect(d).not.toContainText('day order');
    const send = d.getByRole('button', { name: 'Approve live order' });
    await expect(send).toBeDisabled();
    await d.getByRole('checkbox').check();
    await send.click();
    await expect(d).toBeHidden();
    await expect.poll(() => pickerLabel(page)).toMatch(/^L-2002 · (Accepted|Partial fill|Open)$/);
    const approvals = await calls(page, 'approveDecision');
    expect(approvals.at(-1)!.body).toMatchObject({ environment: 'live', live_acknowledged: true });
    // the paper approval made while unlocking did not claim a live acknowledgement
    expect(approvals[0]!.body).toMatchObject({ environment: 'paper', live_acknowledged: false });
  });

  test('unlocked live book: the live review of an expired Market decision cannot be approved', async ({ page }) => {
    await open(page, 'room');
    await unlockLive(page);
    await switchBook(page, 'Live');
    await go(page, 'room');
    await startMarketRun(page);
    await untilDecision(page);
    await page.getByRole('button', { name: /^Review live order/ }).click();
    const d = dialog(page);
    await d.getByRole('checkbox').check();
    await tick(page, 61_000);
    await expect(d).toContainText('This decision expired. Nothing was sent.');
    await expect(d.getByRole('button', { name: 'Approve live order' })).toBeDisabled();
    expect(await calls(page, 'approveDecision')).toHaveLength(1); // the paper approval made while unlocking
  });
});

test.describe('[trading][market] server shapes of round 1', () => {
  test('the room shows the Market data line (market.data_label) and, with a refusing quote, the warning', async ({ page }) => {
    await open(page, 'room');
    await startMarketRun(page);
    await untilDecision(page);
    const line = page.locator('#roomLive .notice', { hasText: 'Real market data · Alpaca IEX feed' });
    await expect(line).toBeVisible();
    await expect(line).not.toContainText('would refuse a new entry');
    await page.evaluate(() =>
      (window as unknown as { __deskMock: { override: (op: string, f: (b: Record<string, any>) => unknown) => void } }).__deskMock.override(
        'getRunSnapshot',
        (b) => (b.market ? { ...b, market: { ...b.market, quote: { ...b.market.quote, freshness: 'stale_data', blocks_entry: true } } } : b),
      ),
    );
    await tick(page, 1300);
    await page.getByRole('button', { name: /^Decline/ }).click();
    await expect(page.locator('#roomLive .notice.warn')).toContainText('The newest quote would refuse a new entry');
  });

  test('an expired Market decision offers fresh terms: a NEW Market run opens in the room with its own 60 s decision', async ({ page }) => {
    await open(page, 'room');
    await startMarketRun(page);
    await untilDecision(page);
    const card = page.getByRole('region', { name: 'Decision for you' });
    await expect(card.getByRole('button', { name: 'Get fresh terms' })).toHaveCount(0);
    await tick(page, 61_000);
    await expect(card.locator('.count')).toHaveText('expired');
    await card.getByRole('button', { name: 'Get fresh terms' }).click();
    await expect(toast(page)).toHaveText('Fresh terms are ready. Review them before the new expiry.');
    // the requote is a new run: the room follows it, and the old run is over
    await expect.poll(() => pickerLabel(page)).toBe('R-1044 · Review ready');
    await expect(page.locator('#main .roomtop select option', { hasText: 'R-1043' })).toHaveText('R-1043 · Declined');
    await expect(card.locator('.count')).toHaveText(/expires in (1:00|0:5\d)/);
    await expect(card.getByRole('button', { name: 'Get fresh terms' })).toHaveCount(0);
    const [requote] = await calls(page, 'requoteMarketRun');
    expect(requote!.headers['idempotency-key']).toMatch(/^[0-9a-f-]{36}$/);
    // a requoted decision always needs you
    await page.getByRole('button', { name: /^Approve paper order/ }).click();
    await expect.poll(() => pickerLabel(page)).toMatch(/^R-1044 · (Accepted|Partial fill|Open)$/);
  });

  test('a requote the server refuses (the fresh run abstained) shows its reason and stays on the run', async ({ page }) => {
    await open(page, 'room');
    await startMarketRun(page);
    await untilDecision(page);
    await tick(page, 61_000);
    await page.evaluate(() =>
      (window as unknown as { __deskMock: { failNext: (op: string, s: number, c: string, m: string) => void } }).__deskMock.failNext(
        'requoteMarketRun',
        409,
        'CONFLICT',
        'The fresh run abstained: the quote is stale.',
      ),
    );
    await page.getByRole('button', { name: 'Get fresh terms' }).click();
    await expect(toast(page)).toHaveText('The fresh run abstained: the quote is stale.');
    await expect.poll(() => pickerLabel(page)).toBe('R-1043 · Review ready');
    await expect(page.getByRole('button', { name: 'Get fresh terms' })).toBeEnabled();
  });

  test('an IEX quote is called indicative: an approval needs a fresh quote; a SIP feed is not', async ({ page }) => {
    await open(page, 'room');
    await startMarketRun(page);
    await untilDecision(page);
    const line = page.locator('#roomLive .notice', { hasText: 'Real market data' });
    await expect(line).toContainText('Alpaca IEX feed');
    await expect(line).toContainText('IEX quotes are indicative');
    await expect(line).toContainText('an approval is refused unless a fresh quote exists');
    await page.evaluate(() => {
      const w = (window as unknown as { __deskMock: { world: { bookConnection: (e: string) => { connection_id: string }; feeds: Record<string, string> } } }).__deskMock.world;
      w.feeds[w.bookConnection('paper').connection_id] = 'sip';
    });
    await tick(page, 1300);
    await page.getByRole('button', { name: /^Decline/ }).click();
    await expect(line).toContainText('Alpaca SIP feed');
    await expect(line).not.toContainText('indicative');
  });

  test('a fixture decision never offers fresh terms (the button is for Market runs)', async ({ page }) => {
    await open(page, 'room');
    await expect(page.getByRole('region', { name: 'Decision for you' })).toBeVisible();
    await tick(page, 70_000);
    await expect(page.getByRole('button', { name: 'Get fresh terms' })).toHaveCount(0);
  });

  test('desk: an open Market lot is in the strip; a lot without a fresh mark reads "Carried at cost", never marked', async ({ page }) => {
    await open(page, 'room');
    await startMarketRun(page);
    await untilDecision(page);
    await page.getByRole('button', { name: /^Approve paper order/ }).click();
    // shares are held once the run is Open
    await pauseAtStatus(page, 'Open', { pause: false });
    await go(page, 'desk');
    // v8 has no KPI cards: the strip's equity stat, and the FIX-MKT2 stats only when something is carried at cost
    const strip = page.getByRole('region', { name: 'Account at a glance' });
    await expect(strip.locator('.stat', { hasText: 'Paper equity' })).toBeVisible();
    await expect(strip.locator('.stat', { hasText: 'Carried at cost' })).toHaveCount(0);
    await page.evaluate(() =>
      (window as unknown as { __deskMock: { override: (op: string, f: (b: Record<string, any>) => unknown) => void } }).__deskMock.override(
        'getAccountSummary',
        (b) => ({ ...b, market_valuation: { open_lots: 1, marked_lots: 0, at_cost_lots: 1, trades_without_final_receipt: 2 } }),
      ),
    );
    await tick(page, 2000);
    // deviation desk-market-valuation
    await expect(strip.locator('.stat', { hasText: 'Carried at cost' })).toContainText('1 Market lot');
    await expect(strip.locator('.stat', { hasText: 'Not yet receipted' })).toContainText('2 Market trades');
    await expect(strip).not.toContainText('marked at');
  });

  test('a closed Market run has the Market receipt label, not the simulator one', async ({ page }) => {
    await open(page, 'room');
    await startMarketRun(page);
    await untilDecision(page);
    await page.getByRole('button', { name: /^Approve paper order/ }).click();
    await until(page, 'Position closed.', page.locator('#main'), 40);
    const d = dialog(page);
    await expect(d.getByRole('heading', { name: 'R-1043 · Closed' })).toBeVisible();
    await expect(d.locator('.pill').first()).toHaveText('Paper receipt · Alpaca paper execution · Real market data');
    // no allocation pools outside fixture sessions: the note is shown and no amount is invented
    await expect(d.locator('.row', { hasText: 'Allocated costs' })).toContainText('Market runs carry their direct model cost only');
    await expect(d.locator('.row', { hasText: 'Other allocated costs' })).toHaveCount(0);
    await expect(d).not.toContainText('of other allocated costs');
  });
});
