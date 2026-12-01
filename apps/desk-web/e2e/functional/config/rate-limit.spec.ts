/**
 * FIX4-RATE: the mock dev server enforces desk-api's per-tenant rate limit (src/mocks/ratelimit.ts mirrors
 * services/desk-api/src/ratelimit.rs), so an app that is too chatty fails here as it did on the real server. The mock
 * keeps one bucket per page load (the real server one per tenant), so the walk stays within one page.
 * Also: a failed read never leaves a screen on "Loading…", never makes the locked banner say "finish setup", and the
 * New research run dialog offers a retry.
 */
import { expect, test, type Page } from '@playwright/test';
import { appUrl } from '../../env';
import { dialog, goto, open, setEnv } from './helpers';

const ROUTES = [
  'desk', 'opportunities', 'room', 'orders', 'receipts', 'mandates', 'guard', 'models', 'studio',
  'strategies', 'lab', 'performance', 'providers', 'brokers', 'golive', 'settings', 'audit',
];

type Fail = [string, number, string, string];
/** Queues read failures before the app's first request (a page load starts a new mock world). */
async function failBeforeLoad(page: Page, fail: Fail[]): Promise<void> {
  await page.addInitScript((f) => {
    (window as unknown as { __deskMockOptions: unknown }).__deskMockOptions = { fail: f };
  }, fail);
}

/** Counts the 429 answers the page receives from now on. */
async function count429(page: Page): Promise<() => Promise<number>> {
  await page.evaluate(() => {
    const w = window as unknown as { fetch: typeof fetch; __limited: number };
    const inner = w.fetch;
    w.__limited = 0;
    w.fetch = (async (...args: Parameters<typeof fetch>) => {
      const res = await inner(...args);
      if (res.status === 429) w.__limited++;
      return res;
    }) as typeof fetch;
  });
  return () => page.evaluate(() => (window as unknown as { __limited: number }).__limited);
}

test.describe('[rate] the mock server enforces the rate limit', () => {
  test('a burst of reads past the budget is refused with 429, Retry-After and retry_class safe', async ({ page }) => {
    await open(page, 'audit');
    const answers = await page.evaluate(async () => {
      const out: { status: number; retry: string | null; body: unknown }[] = [];
      for (let i = 0; i < 260; i++) {
        const res = await fetch('/v1/health');
        if (res.status === 429) {
          out.push({ status: res.status, retry: res.headers.get('Retry-After'), body: await res.json() });
          break;
        }
      }
      return out;
    });
    expect(answers).toHaveLength(1);
    expect(Number(answers[0]!.retry)).toBeGreaterThanOrEqual(1);
    expect(answers[0]!.body).toMatchObject({ code: 'RATE_LIMITED', retry_class: 'safe' });
  });

  test('walking all 17 screens twice in one page is never rate-limited and every screen renders', async ({ page }) => {
    test.setTimeout(60_000);
    await open(page, 'desk');
    const limited = await count429(page);
    for (const route of [...ROUTES, ...ROUTES]) {
      await goto(page, route);
      await expect(page.locator('#main')).not.toContainText('Too many requests');
    }
    expect(await limited()).toBe(0);
    await expect(page.locator('#toast')).not.toContainText('Too many requests');
  });
});

test.describe('[rate] failed reads', () => {
  test('Mandates shows the failed read, not "Loading…", and recovers by itself', async ({ page }) => {
    await open(page, 'audit');
    await page.evaluate(() =>
      (window as unknown as { __deskMock: { failNext: (...a: unknown[]) => void } }).__deskMock.failNext(
        'listMandates', 503, 'UNAVAILABLE', 'The desk is busy.',
      ),
    );
    await goto(page, 'mandates');
    await expect(page.locator('#main .tiles')).toContainText('The desk is busy.');
    await expect(page.locator('#main .tiles')).not.toContainText('Loading…');
    // the shell retries a failed read within seconds; the tiles replace the notice
    await expect(page.locator('#main .tiles .card').first()).toBeVisible({ timeout: 12_000 });
    await expect(page.locator('#main .tiles')).not.toContainText('The desk is busy.');
  });

  test('the locked banner never asks to finish setup when live access could not be read', async ({ page }) => {
    // the first read, the re-read on the book switch and the first retry all fail
    const busy: Fail = ['getLiveAccess', 503, 'UNAVAILABLE', 'The desk is busy.'];
    await failBeforeLoad(page, [busy, busy, busy]);
    await page.goto(appUrl() + '#desk');
    await expect(page.locator('#main h1').first()).toBeVisible();
    await setEnv(page, 'Live');
    const banner = page.locator('#main .attn-item');
    await expect(banner).toContainText('Live trading is locked');
    await expect(banner).toContainText('could not be read, so it is unknown');
    await expect(banner).not.toContainText('finish live access setup');
    // read again within seconds: the server's state replaces "unknown"
    await expect(banner).not.toContainText('unknown', { timeout: 20_000 });
  });

  test('New research run: a failed mandates read offers a retry, and the cached mandates fill the form', async ({ page }) => {
    // the Desk reads the mandates when it opens and the dialog shares that read: both attempts fail
    const busy: Fail = ['listMandates', 503, 'UNAVAILABLE', 'The desk is busy.'];
    await failBeforeLoad(page, [busy, busy]);
    await page.goto(appUrl() + '#desk');
    // v8: Ctrl/Cmd-K opens "Ask the desk"; the run is started from the Desk strip's "New research run"
    const start = page.locator('[aria-label="Account at a glance"]').getByRole('button', { name: 'New research run' });
    await start.click();
    await expect(dialog(page)).toContainText('The desk is busy.');
    await dialog(page).getByRole('button', { name: 'Try again' }).click();
    await expect(dialog(page).locator('#runForm')).toBeVisible();
    await expect(dialog(page).getByLabel('Mandate')).toContainText('Event-driven equities');
    // closing and opening it again reuses the mandates already read
    await page.keyboard.press('Escape');
    const reads = await page.evaluate(
      () => (window as unknown as { __deskMock: { calls: { operation: string }[] } }).__deskMock.calls.filter((c) => c.operation === 'listMandates').length,
    );
    await start.click();
    await expect(dialog(page).locator('#runForm')).toBeVisible();
    const again = await page.evaluate(
      () => (window as unknown as { __deskMock: { calls: { operation: string }[] } }).__deskMock.calls.filter((c) => c.operation === 'listMandates').length,
    );
    expect(again).toBe(reads);
  });

  test('the theme toggle saves the preference also when the preferences read failed', async ({ page }) => {
    await failBeforeLoad(page, [['getPreferences', 503, 'UNAVAILABLE', 'The desk is busy.']]);
    await page.goto(appUrl() + '#audit');
    await expect(page.locator('#main h1').first()).toBeVisible();
    await page.getByRole('button', { name: 'Switch to dark theme' }).click();
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
    const saved = () =>
      page.evaluate(() =>
        (window as unknown as { __deskMock: { calls: { operation: string; body: { theme?: string } }[] } }).__deskMock.calls
          .filter((c) => c.operation === 'putPreferences')
          .map((c) => c.body.theme),
      );
    await expect.poll(saved).toEqual(['dark']);
  });

  test('the first GET /v1/me refused with 429: Model routing says so, then recovers after Retry-After', async ({ page }) => {
    // the mock answers a queued 429 with Retry-After: 5
    await failBeforeLoad(page, [['getMe', 429, 'RATE_LIMITED', 'Too many requests.']]);
    await page.goto(appUrl() + '#models');
    await expect(page.locator('#main h1').first()).toBeVisible();
    await expect(page.locator('#main')).toContainText('too many requests');
    await expect(page.locator('section.card.sumbar[aria-label="Routing summary"]')).toBeVisible({ timeout: 12_000 });
    await expect(page.locator('#main')).not.toContainText('Loading…');
  });

  test('Market-run dialog: a universe read refused with 429 says it is retrying, then shows the empty universe', async ({ page }) => {
    // the mock answers a queued 429 with Retry-After: 5
    await failBeforeLoad(page, [['getMarketUniverse', 429, 'RATE_LIMITED', 'Too many requests.']]);
    await page.goto(appUrl() + '#desk');
    await page.locator('[aria-label="Account at a glance"]').getByRole('button', { name: 'New research run' }).click();
    await dialog(page).locator('#runForm select[name="source"]').selectOption('market');
    await expect(dialog(page)).toContainText(/too many requests\. Retrying in \d+ s\./);
    await expect(dialog(page)).toContainText('No symbols in the market universe yet.', { timeout: 12_000 });
    await expect(dialog(page).getByRole('link', { name: 'Open Broker connections' })).toBeVisible();
    await expect(dialog(page)).not.toContainText('Retrying in');
  });
});
