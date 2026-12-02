/**
 * Helpers of the stack suite (playwright.stack.config.ts): the built web app against the REAL backend.
 * There is no mock seam here (window.__deskMock does not exist in this build) and no page clock: the server owns time.
 *
 * Every test gets the `watch` fixture (automatic): it records toasts (through a MutationObserver on #toast, so a toast
 * that hides after 3.6 s is never missed), console errors, page errors and failed /v1 requests, and writes them into
 * the test's annotations so a failure report shows what the server said.
 */
import { test as base, expect, type APIRequestContext, type Locator, type Page, type PlaywrightWorkerArgs, type TestInfo } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { randomUUID } from 'node:crypto';
import { resolve } from 'node:path';
import { ROOT, ROUTES, type Route } from '../env';
import { AUTH_STATE, LIVE_ONLY, OFF_ONLY, PHASE, RUN_DIR, STACK_URL } from './paths';

export { expect, LIVE_ONLY, OFF_ONLY, PHASE, ROUTES, type Route };

/** Rail names (src/routes.ts `names`). */
export const NAMES: Record<Route, string> = {
  desk: 'Desk',
  opportunities: 'Opportunities',
  room: 'Agent Room',
  orders: 'Positions & orders',
  receipts: 'Trade receipts',
  mandates: 'Mandates',
  golive: 'Live access',
  guard: 'Safety controls',
  models: 'Model routing',
  studio: 'Agent Studio',
  strategies: 'Strategy library',
  lab: 'Evaluation lab',
  performance: 'Performance',
  providers: 'Providers & API',
  brokers: 'Broker connections',
  settings: 'Workspace settings',
  audit: 'Activity log',
};

/** copy.shell.signIn: the signed-out desk */
export const SIGNED_OUT = 'Open the setup link printed by deskctl init to sign in.';
export const TERMINAL = /^(Closed|Declined|Abstained)$/;

export const esc = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

// ---------------------------------------------------------------- fixture: toasts, console, failed requests

export interface Failure {
  method: string;
  path: string;
  status: number;
  code?: string;
  message?: string;
}
export interface Watch {
  console: string[];
  pageErrors: string[];
  /** /v1 answers >= 400 and /v1 requests that failed for another reason than an abort */
  failed: Failure[];
  /** every /v1 request the APP made ("GET /v1/..."); the harness's own reads (page.request) are not page requests */
  requests: string[];
  /** forget what was recorded so far (per-route checks of the boot sweep) */
  reset(): void;
}

/** Runs in the page before the app: every toast() call replaces #toast's text, which is a childList mutation. */
const TOAST_RECORDER = () => {
  const w = window as unknown as { __stackToasts: string[] };
  w.__stackToasts = [];
  let watched: Element | null = null;
  const attach = () => {
    const el = document.getElementById('toast');
    if (!el || el === watched) return;
    watched = el;
    new MutationObserver(() => {
      const text = (el.textContent ?? '').trim();
      if (text) w.__stackToasts.push(text);
    }).observe(el, { childList: true, characterData: true, subtree: true });
  };
  new MutationObserver(attach).observe(document, { childList: true, subtree: true });
};

export const test = base.extend<{ watch: Watch }>({
  watch: [
    async ({ page }, use, testInfo) => {
      const w: Watch = {
        console: [],
        pageErrors: [],
        failed: [],
        requests: [],
        reset() {
          this.requests.length = 0;
          this.console.length = 0;
          this.pageErrors.length = 0;
          this.failed.length = 0;
        },
      };
      const all: Failure[] = [];
      // the build may reference web fonts; this machine may be offline: answer them empty instead of failing
      await page.route(/^https:\/\/fonts\.(googleapis|gstatic)\.com\//, (r) =>
        r.fulfill({ status: 200, contentType: r.request().url().includes('googleapis') ? 'text/css' : 'font/woff2', body: '' }),
      );
      await page.addInitScript(TOAST_RECORDER);
      page.on('console', (m) => {
        if (m.type() === 'error' && !/fonts\.g(oogleapis|static)\.com/.test(m.text() + (m.location().url ?? ''))) w.console.push(m.text());
      });
      page.on('pageerror', (e) => w.pageErrors.push(String(e)));
      page.on('request', (req) => {
        const url = new URL(req.url());
        if (url.pathname.startsWith('/v1/')) w.requests.push(req.method() + ' ' + url.pathname);
      });
      page.on('response', async (res) => {
        const url = new URL(res.url());
        if (!url.pathname.startsWith('/v1/') || res.status() < 400) return;
        const f: Failure = { method: res.request().method(), path: url.pathname + url.search, status: res.status() };
        try {
          const body = await res.json();
          f.code = body?.code;
          f.message = body?.message;
        } catch {
          /* no JSON body */
        }
        w.failed.push(f);
        all.push(f);
      });
      page.on('requestfailed', (req) => {
        const url = new URL(req.url());
        if (!url.pathname.startsWith('/v1/')) return;
        const error = req.failure()?.errorText ?? '';
        // navigation and closing the event stream abort requests: not a failure of the server
        if (/ERR_ABORTED|aborted/i.test(error)) return;
        const f: Failure = { method: req.method(), path: url.pathname, status: 0, message: error };
        w.failed.push(f);
        all.push(f);
      });

      await use(w);

      const toasts = await page.evaluate(() => (window as unknown as { __stackToasts?: string[] }).__stackToasts ?? []).catch(() => [] as string[]);
      note(testInfo, 'toasts (last page)', toasts.length ? toasts.join(' | ') : '(none)');
      if (all.length) note(testInfo, '/v1 answers >= 400', all.map(fmtFailure).join(' | '));
      if (w.pageErrors.length) note(testInfo, 'page errors', w.pageErrors.join(' | '));
      if (harnessWaits.length) note(testInfo, 'harness requests that waited out a 429', harnessWaits.splice(0).join(' | '));

      if (testInfo.status !== testInfo.expectedStatus) {
        await settleRuns(page, testInfo);
        await attachServerLogs(testInfo);
        // the line reporter prints attachments but not annotations: keep the notes with the failure
        await testInfo.attach('notes', {
          body: testInfo.annotations.map((a) => `${a.type}: ${a.description ?? ''}`).join('\n'),
          contentType: 'text/plain',
        });
      }
      startedRuns.delete(testInfo.testId);
    },
    { auto: true },
  ],
});

/** Runs started by each test (startRecordedRun), so a failed test can drive them to an end. */
const startedRuns = new Map<string, string[]>();

/**
 * After a failure: a run left frozen with a working order or a held position would trip OUTSTANDING_ORDER for every
 * later approval. Resume it at 4x, cancel what is working, flatten what is held, and wait briefly. Best effort.
 */
async function settleRuns(page: Page, t: TestInfo): Promise<void> {
  const ids = startedRuns.get(t.testId) ?? [];
  if (!ids.length) return;
  const done: string[] = [];
  try {
    const { paper } = await accounts(page);
    for (const id of ids) {
      const run = await get(page, `/v1/runs/${id}`);
      if (TERMINAL.test(run.status)) continue;
      await call(page, 'POST', `/v1/runs/${id}/clock`, { action: 'resume' });
      await call(page, 'POST', `/v1/runs/${id}/clock`, { action: 'speed', speed: 4 });
      const item = (await get(page, `/v1/accounts/${paper}/orders`)).items.find((i: { run_id: string }) => i.run_id === id);
      if (item?.status === 'Accepted') {
        const r = await call(page, 'POST', `/v1/accounts/${paper}/orders/cancel-working`, { reason: 'Stack suite clean-up after a failure' }, idem());
        done.push(`${run.display_id}: cancel-working ${r.status}`);
      } else if (item?.shares_held > 0) {
        const plan = await call(page, 'POST', `/v1/accounts/${paper}/flatten/preview`);
        const r = plan.ok
          ? await call(page, 'POST', `/v1/accounts/${paper}/flatten`, { plan_digest: plan.json.plan_digest, reason: 'Stack suite clean-up after a failure' }, idem())
          : plan;
        done.push(`${run.display_id}: flatten ${r.status}`);
      } else done.push(`${run.display_id}: resumed (${run.status})`);
    }
    await expect
      .poll(async () => {
        const items = (await get(page, `/v1/accounts/${paper}/orders`)).items as { run_id: string; shares_held: number; status: string }[];
        return items.filter((i) => ids.includes(i.run_id) && (i.shares_held > 0 || i.status === 'Accepted')).length;
      }, { timeout: 20_000, ...SERVER_POLL })
      .toBe(0)
      .catch(() => done.push('still holding after 20 s'));
  } catch (error) {
    done.push('clean-up error: ' + (error as Error).message);
  }
  if (done.length) note(t, 'clean-up after failure', done.join(' | '));
}

/** stop_stack deletes the run directory: keep the tail of the server logs with the failed test. */
async function attachServerLogs(t: TestInfo): Promise<void> {
  if (!RUN_DIR) return;
  for (const name of ['api', 'worker', 'research']) {
    try {
      const lines = readFileSync(resolve(RUN_DIR, name + '.log'), 'utf8').split('\n');
      await t.attach(name + '.log (tail)', { body: lines.slice(-200).join('\n'), contentType: 'text/plain' });
    } catch {
      /* no such log */
    }
  }
}

export const fmtFailure = (f: Failure) => `${f.method} ${f.path} -> ${f.status}${f.code ? ' ' + f.code : ''}${f.message ? ' "' + f.message + '"' : ''}`;

export function note(t: TestInfo, type: string, description: string): void {
  t.annotations.push({ type, description });
}

// ---------------------------------------------------------------- navigation

/**
 * The screen is there and the app is signed in. v8 (docs/design/ennead-v8-reference.html): every screen has its
 * page head h1 except the Desk, whose landmark is the "Account at a glance" strip (its h1 exists only while something
 * needs you; the all-clear state keeps an h2, rulings §14), and the Agent Room, whose landmark is its run bar.
 */
export async function ready(page: Page, route: Route): Promise<void> {
  await expect(page).toHaveURL(new RegExp('#' + route + '$'));
  await expect(landmark(page, route)).toBeVisible();
  await expect(page.locator('#main')).not.toContainText(SIGNED_OUT);
}
export const landmark = (page: Page, route: Route): Locator =>
  route === 'desk'
    ? page.locator('#main').getByRole('region', { name: 'Account at a glance' })
    : route === 'room'
      ? page.locator('#main .roomtop')
      : page.locator('#main h1').first();

/** A fresh page load of a screen. */
export async function open(page: Page, route: Route): Promise<void> {
  await page.goto('/#' + route);
  await ready(page, route);
}

/** The rail link, as a user moves between screens (keeps the page, its toasts and its run selection). */
export async function nav(page: Page, route: Route): Promise<void> {
  await page.locator('#nav').getByRole('link', { name: new RegExp('^' + esc(NAMES[route])) }).click();
  await ready(page, route);
}

export async function reload(page: Page, route: Route): Promise<void> {
  await page.reload();
  await ready(page, route);
}

export const dialog = (page: Page) => page.getByRole('dialog');
export const dialogTitle = (page: Page) => page.locator('#dialogTitle');

export async function closeDialog(page: Page): Promise<void> {
  const d = dialog(page);
  if (await d.isVisible()) {
    await d.getByRole('button', { name: 'Close dialog' }).click();
    await expect(d).toBeHidden();
  }
}

export const book = (page: Page, which: 'Paper' | 'Live') =>
  page.getByRole('group', { name: 'Environment' }).getByRole('button', { name: which, exact: true });

export async function setBook(page: Page, which: 'Paper' | 'Live'): Promise<void> {
  if ((await book(page, which).getAttribute('aria-pressed')) === 'true') return;
  await book(page, which).click();
  await expect(book(page, which)).toHaveAttribute('aria-pressed', 'true');
}

/** The theme button names the theme it switches TO; the workspace preference is saved on the server. */
export async function setTheme(page: Page, theme: 'light' | 'dark'): Promise<void> {
  const html = page.locator('html');
  if ((await html.getAttribute('data-theme')) === theme) return;
  const [res] = await Promise.all([
    // the app saves the theme only once it has read the preferences: a bounded wait names that failure
    page.waitForResponse((r) => r.request().method() === 'PUT' && new URL(r.url()).pathname === '/v1/workspace/preferences', { timeout: 10_000 }),
    page.getByRole('button', { name: `Switch to ${theme} theme` }).click(),
  ]);
  expect(res.ok(), `PUT /v1/workspace/preferences answered ${res.status()}`).toBe(true);
  await expect(html).toHaveAttribute('data-theme', theme);
}

/** Rows of the screen's table whose text contains `text`. */
export const rowsWith = (page: Page, text: string) => page.locator('#main table tbody tr').filter({ hasText: text });
/** A cell by its column header (Table cells carry the header as data-label). */
export const cell = (row: Locator, header: string) => row.locator(`td[data-label="${header}"]`);

// ---------------------------------------------------------------- toasts

export const toastMark = (page: Page): Promise<number> =>
  page.evaluate(() => ((window as unknown as { __stackToasts?: string[] }).__stackToasts ?? []).length);

const toastsSince = (page: Page, mark: number): Promise<string[]> =>
  page.evaluate((m) => ((window as unknown as { __stackToasts?: string[] }).__stackToasts ?? []).slice(m), mark);

/** Waits for a toast after `mark` that equals `match` (string) or matches it (RegExp); returns its text. */
export async function expectToast(page: Page, mark: number, match: string | RegExp, timeout = 15_000): Promise<string> {
  const re = typeof match === 'string' ? new RegExp('(^|\\n)' + esc(match) + '(\\n|$)') : new RegExp('(^|\\n)(' + match.source.replace(/^\^|\$$/g, '') + ')(\\n|$)', match.flags);
  let seen: string[] = [];
  await expect
    .poll(async () => {
      seen = await toastsSince(page, mark);
      return seen.join('\n');
    }, { timeout, message: `a toast ${String(match)}` })
    .toMatch(re);
  return seen.find((t) => re.test(t)) ?? '';
}

/** The first toast after `mark`, whatever it says. */
export async function anyToast(page: Page, mark: number, timeout = 15_000): Promise<string> {
  let seen: string[] = [];
  await expect.poll(async () => (seen = await toastsSince(page, mark)).length, { timeout, message: 'a toast' }).toBeGreaterThan(0);
  return seen[0]!;
}

// ---------------------------------------------------------------- server reads (the same session as the page)

export interface ApiAnswer<T = any> {
  status: number;
  ok: boolean;
  json: T;
}

export async function call<T = any>(
  page: Page | APIRequestContext,
  method: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE',
  path: string,
  body?: unknown,
  headers: Record<string, string> = {},
): Promise<ApiAnswer<T>> {
  const req = 'request' in page ? page.request : page;
  // The harness's own traffic shares the tenant's rate limit with the app. A 429 is refused before anything happens,
  // so the harness waits out Retry-After and asks again (same Idempotency-Key). The app's own 429s are never retried
  // here: they stay visible to the `watch` fixture and fail the boot sweep.
  const deadline = Date.now() + RATE_WAIT_MS;
  for (;;) {
    const res = await req.fetch(path, { method, data: body, headers: { Accept: 'application/json', ...headers } });
    const text = await res.text();
    let json: any;
    try {
      json = text ? JSON.parse(text) : undefined;
    } catch {
      json = text;
    }
    if (res.status() === 429 && Date.now() < deadline) {
      const after = Number(res.headers()['retry-after']);
      const waitMs = Math.min(Number.isFinite(after) && after > 0 ? after * 1000 : 5_000, deadline - Date.now(), 30_000);
      harnessWaits.push(`${method} ${path} 429, waited ${Math.round(waitMs / 1000)} s`);
      await new Promise((r) => setTimeout(r, waitMs));
      continue;
    }
    return { status: res.status(), ok: res.ok(), json };
  }
}

/** How long one harness request may wait out the rate limit in total. */
const RATE_WAIT_MS = 65_000;
/** 429 waits of the harness's own requests (written into the annotations of the test). */
export const harnessWaits: string[] = [];
/** Intervals of the harness's own server polling: gentle on the shared rate limit. */
export const SERVER_POLL = { intervals: [1_000, 2_000, 3_000] };

export async function get<T = any>(page: Page | APIRequestContext, path: string): Promise<T> {
  const r = await call<T>(page, 'GET', path);
  if (!r.ok) throw new Error(`GET ${path} answered ${r.status}: ${JSON.stringify(r.json)}`);
  return r.json;
}

export const idem = () => ({ 'Idempotency-Key': randomUUID() });

export interface Accounts {
  paper: string;
  live: string;
}
let accountsCache: Accounts | undefined;
/** The paper and live account ids (fixed for the life of the stack: read once per worker). */
export async function accounts(page: Page | APIRequestContext): Promise<Accounts> {
  if (accountsCache) return accountsCache;
  const me = await get(page, '/v1/me');
  const of = (env: string) => (me.accounts as { account_id: string; environment: string }[]).find((a) => a.environment === env)?.account_id;
  const paper = of('paper');
  const live = of('live');
  if (!paper || !live) throw new Error('/v1/me does not list a paper and a live account: ' + JSON.stringify(me.accounts));
  return (accountsCache = { paper, live });
}

export async function liveAccess(page: Page | APIRequestContext) {
  return get(page, '/v1/live-access');
}
export const step = (access: any, key: string) => (access.steps as any[]).find((s) => s.key === key) ?? { key, done: false };

/** An API session outside a test's page (afterAll clean-up). Dispose it. */
export const apiSession = (playwright: PlaywrightWorkerArgs['playwright']) =>
  playwright.request.newContext({ baseURL: STACK_URL, storageState: AUTH_STATE });

/** Waits for the app's own request (method + path regex) and returns the response. Start it before the click. */
export const response = (page: Page, method: string, path: RegExp) =>
  page.waitForResponse((r) => r.request().method() === method && path.test(new URL(r.url()).pathname));

// ---------------------------------------------------------------- activity

export interface Activity {
  time: string;
  kind: string;
  message: string;
}
const actKey = (a: Activity) => a.time + '|' + a.kind + '|' + a.message;

export async function activityMark(page: Page): Promise<Activity[]> {
  return (await get(page, '/v1/activity')).items;
}

/**
 * The server logged something new since `before` (optionally matching `match`), and the Activity log shows it.
 * The new messages go into the annotations: the exact wording is the server's.
 */
export async function expectNewActivity(page: Page, t: TestInfo, before: Activity[], match?: RegExp): Promise<Activity[]> {
  const seen = new Set(before.map(actKey));
  let fresh: Activity[] = [];
  await expect
    .poll(async () => {
      fresh = (await activityMark(page)).filter((a) => !seen.has(actKey(a)));
      return fresh.map((a) => a.message).join('\n');
    }, { timeout: 30_000, ...SERVER_POLL, message: 'new activity' + (match ? ' matching ' + match : '') })
    .toMatch(match ?? /\S/);
  note(t, 'new activity', fresh.map((a) => `[${a.kind}] ${a.message}`).join(' | '));
  await nav(page, 'audit');
  for (const a of fresh.slice(0, 8)) await expect(rowsWith(page, a.message).first()).toBeVisible();
  return fresh;
}

// ---------------------------------------------------------------- money as the screens print it

const group = (int: string) => int.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
/** "2001.20" -> "$2,001.20" (moneyStr) */
export function usd(d: string): string {
  const m = d.trim().replace(/^[-+−]/, '');
  const [i, f = ''] = m.split('.');
  return '$' + group(i!) + '.' + (f + '00').slice(0, 2);
}
/** "27.40" -> "+$27.40", "-1.00" -> "−$1.00" (smoney) */
export function susd(d: string): string {
  const neg = /^[-−]/.test(d.trim()) && /[1-9]/.test(d);
  return (neg ? '−' : '+') + usd(d);
}
export const TWO_DP = /^-?\d+\.\d{2}$/;

/** fixtures/earnings-session/session.json `expected_receipt` (golden values; never re-derived here) */
export function expectedReceipt(): Record<string, string> {
  const fx = JSON.parse(readFileSync(resolve(ROOT, 'fixtures/earnings-session/session.json'), 'utf8'));
  return fx.expected_receipt;
}

// ---------------------------------------------------------------- the Agent Room and recorded runs

export const picker = (page: Page) => page.locator('#main select[name="activeRun"]');

/** "R-1043 · Review ready": the selected run of the Agent Room picker ('' while it re-renders). */
export async function selectedRun(page: Page): Promise<string> {
  try {
    return await picker(page).evaluate((s: HTMLSelectElement) => s.selectedOptions[0]?.text ?? '', undefined, { timeout: 2_000 });
  } catch {
    return '';
  }
}

/** After a reload the Room shows the newest run: pick ours by its display id. */
export async function selectRun(page: Page, displayId: string): Promise<void> {
  const option = picker(page).locator('option').filter({ hasText: new RegExp('^' + esc(displayId) + ' · ') });
  await expect(option).toHaveCount(1, { timeout: 20_000 });
  await picker(page).selectOption((await option.getAttribute('value')) ?? '');
  await expect.poll(() => selectedRun(page)).toMatch(new RegExp('^' + esc(displayId) + ' · '));
  await ensureLiveView(page);
}

export async function waitRunStatus(page: Page, displayId: string, status: string | RegExp, timeout = 60_000): Promise<string> {
  const want = typeof status === 'string' ? esc(status) : status.source.replace(/^\^|\$$/g, '');
  const re = new RegExp('^' + esc(displayId) + ' · (' + want + ')$');
  let text = '';
  await expect.poll(async () => (text = await selectedRun(page)), { timeout, message: `${displayId} reaches ${String(status)}` }).toMatch(re);
  return text.split(' · ')[1] ?? '';
}

export interface StartedRun {
  runId: string;
  displayId: string;
  status: string;
  mandate: string;
}

/** Agent Room > New research run > Recorded session > Start the crew, as a user does it (paper book). */
export async function startRecordedRun(page: Page, t: TestInfo, snapshot = 'Earnings session'): Promise<StartedRun> {
  await nav(page, 'room');
  await page.locator('#main .roomtop').getByRole('button', { name: 'New research run' }).click();
  const d = dialog(page);
  await expect(dialogTitle(page)).toHaveText('Start a research run');
  const form = d.locator('#runForm');
  await expect(form).toBeVisible();
  await form.locator('select[name="source"]').selectOption({ label: 'Recorded session' });
  await form.locator('select[name="fixture"]').selectOption({ label: snapshot });
  const mandate = await form.locator('select[name="mandate"]').evaluate((s: HTMLSelectElement) => s.selectedOptions[0]?.text ?? '');
  const mark = await toastMark(page);
  const [res] = await Promise.all([
    response(page, 'POST', /^\/v1\/mandates\/[^/]+\/runs$/),
    form.getByRole('button', { name: 'Start the crew' }).click(),
  ]);
  const json = await res.json().catch(() => ({}));
  expect(res.ok(), `startRun answered ${res.status()}: ${json?.message}`).toBe(true);
  note(t, 'run started', `${json.display_id} (${json.run_id}) on "${mandate}", status ${json.status}`);
  startedRuns.set(t.testId, [...(startedRuns.get(t.testId) ?? []), json.run_id]);
  await expectToast(page, mark, json.status === 'Abstained' ? 'A research gate blocked the entry' : 'The crew is on it');
  await expect(page).toHaveURL(/#room$/);
  await expect.poll(() => selectedRun(page)).toMatch(new RegExp('^' + esc(json.display_id) + ' · '));
  await ensureLiveView(page);
  return { runId: json.run_id, displayId: json.display_id, status: json.status, mandate };
}

export const approveButton = (page: Page) => page.getByRole('button', { name: /^Approve paper order/ });
export const declineButton = (page: Page) => page.getByRole('region', { name: 'Decision for you' }).getByRole('button', { name: /^Decline/ });
export const playButton = (page: Page) => page.locator('#tplay');

/** Approve paper order in the call card; the server's answer must be a success. */
export async function approvePaper(page: Page): Promise<void> {
  await expect(approveButton(page)).toBeEnabled({ timeout: 20_000 });
  const [res] = await Promise.all([response(page, 'POST', /^\/v1\/decisions\/[^/]+\/approve$/), approveButton(page).click()]);
  const json = await res.json().catch(() => ({}));
  expect(res.ok(), `approveDecision answered ${res.status()}: ${json?.message}`).toBe(true);
}

/** The speed button cycles 1x, 2x, 4x (a server clock control while the run is live). */
export async function setSpeed(page: Page, speed: 1 | 2 | 4): Promise<void> {
  const btn = page.locator('#tspeed');
  for (let i = 0; i < 3; i++) {
    const label = (await btn.getAttribute('aria-label')) ?? '';
    if (label === `Playback speed ${speed}×`) return;
    await btn.click();
    await expect(btn).not.toHaveAttribute('aria-label', label);
  }
  await expect(btn).toHaveAttribute('aria-label', `Playback speed ${speed}×`);
}

/**
 * Clicks Pause in the Room the moment the picked run shows `status` (done in the page, so a status that lasts one
 * 1.8 s bar is not missed). Start it BEFORE the action that moves the run; await the result after.
 */
export function pauseWhen(page: Page, displayId: string, status: string, timeout = 60_000): Promise<{ clicked: boolean; seen: string }> {
  return page.evaluate(
    ({ target, timeout }) =>
      new Promise<{ clicked: boolean; seen: string }>((done) => {
        const started = Date.now();
        const timer = setInterval(() => {
          const sel = document.querySelector<HTMLSelectElement>('#main select[name="activeRun"]');
          const text = sel?.selectedOptions[0]?.text ?? '';
          const btn = document.querySelector<HTMLButtonElement>('#tplay');
          if (text === target && btn && !btn.disabled && /Pause/.test(btn.textContent ?? '')) {
            btn.click();
            clearInterval(timer);
            done({ clicked: true, seen: text });
          } else if (Date.now() - started > timeout) {
            clearInterval(timer);
            done({ clicked: false, seen: text });
          }
        }, 15);
      }),
    { target: displayId + ' · ' + status, timeout },
  );
}

/** The run clock is paused by the user (not waiting for a call). */
export async function expectPaused(page: Page): Promise<void> {
  await expect(playButton(page)).toHaveText(/Stream live|Continue/);
}

export async function resume(page: Page): Promise<void> {
  await expect(playButton(page)).toHaveText(/Stream live|Continue/);
  const [res] = await Promise.all([response(page, 'POST', /^\/v1\/runs\/[^/]+\/clock$/), playButton(page).click()]);
  expect(res.ok(), `controlRunClock answered ${res.status()}`).toBe(true);
  await expect(playButton(page)).toHaveText(/Pause/);
}

/**
 * A closed run's state cell (Positions & orders "Order state", Trade receipts "Disposition"). Rulings §20: while the
 * run's receipt is provisional the cell carries a "Provisional" warn pill next to the state; once final, the pill
 * goes (the screen follows within its ~15 s pace when no event announces it).
 */
export async function expectClosedState(page: Page, stateCell: Locator, runId: string): Promise<void> {
  await expect(stateCell).toHaveText(/^Closed(Provisional)?$/);
  const status = (await get(page, `/v1/runs/${runId}/receipt`)).status;
  const pill = stateCell.locator('.pill.warn', { hasText: 'Provisional' });
  if (status === 'final') await expect(stateCell, 'a final receipt shows no Provisional pill').toHaveText('Closed', { timeout: 20_000 });
  else
    await expect
      .poll(async () => (await pill.count()) > 0 || (await get(page, `/v1/runs/${runId}/receipt`)).status === 'final', {
        timeout: 10_000,
        ...SERVER_POLL,
        message: 'a provisional receipt shows the Provisional pill (or has just turned final)',
      })
      .toBe(true);
}

/** The Agent Room's view switch (v8: Live, Story, Crew, Evidence). */
export const roomViews = (page: Page) => page.locator('#main .roomtop').getByRole('group', { name: 'View' });
export async function setRoomView(page: Page, view: 'Live' | 'Story' | 'Crew' | 'Evidence'): Promise<void> {
  const b = roomViews(page).getByRole('button', { name: view, exact: true });
  if ((await b.getAttribute('aria-pressed')) !== 'true') await b.click();
  await expect(b).toHaveAttribute('aria-pressed', 'true');
}
/** The run controls live in the Live view: select it when the switch is there (a no-op otherwise). */
export async function ensureLiveView(page: Page): Promise<void> {
  if (await roomViews(page).count()) await setRoomView(page, 'Live');
}

/** The Desk's "Needs you" queue (v8, rulings §3): one item at a time, Previous / Next item. */
export const deskQueueTitle = (page: Page) => page.locator('#main .qhead h1');
export const deskQueueCount = (page: Page) => page.locator('#main .qhead .eyebrow');
/**
 * The queue column of the Desk: the header and the item shown (v8 `desk`: `.deskq > div` first, then the watch card,
 * whose head names the Room's current run and must not be mistaken for the item).
 */
export const deskQueueItem = (page: Page) => page.locator('#main .deskq > div').first();
/** What the Desk queue SHOWS at one instant: the count line and the item, as rendered (innerText), read in one go. */
export interface DeskQueueShot {
  /** the count line as shown, spaces collapsed (CSS upper-cases it: "NEEDS YOU · 1 OF 2") */
  count: string;
  index: number;
  total: number;
  title: string;
  /** the visible text of the queue column's first box (header and item), spaces collapsed */
  text: string;
}

/**
 * One atomic read of the shown queue item, or null when no item is shown (all clear, loading, a notice). innerText,
 * not textContent: only what is rendered counts, so text that is in the DOM but hidden is never taken for an item.
 */
export const deskQueueShot = (page: Page): Promise<DeskQueueShot | null> =>
  page.evaluate(() => {
    const flat = (x: string | undefined | null) => (x ?? '').replace(/\s+/g, ' ').trim();
    const box = document.querySelector<HTMLElement>('#main .deskq > div');
    const eyebrow = box?.querySelector<HTMLElement>('.qhead .eyebrow');
    if (!box || !eyebrow || !eyebrow.getClientRects().length) return null;
    const count = flat(eyebrow.innerText);
    const m = /(\d+) of (\d+)/i.exec(count);
    if (!m) return null;
    return { count, index: Number(m[1]), total: Number(m[2]), title: flat(box.querySelector<HTMLElement>('.qhead h1')?.innerText), text: flat(box.innerText) };
  });

const shotLine = (s: DeskQueueShot) => `[${s.count}] ${s.title}: ${s.text.slice(0, 200)}`;

/** Presses Previous / Next item and waits for the count line to show `want` of the same `total`; null when the queue changed under it. */
async function deskQueueStep(page: Page, name: 'Previous item' | 'Next item', want: number, total: number): Promise<DeskQueueShot | null> {
  try {
    // a short limit: a button that a re-render disabled or removed must not hold the walk for the whole test
    await page.locator('#main .qhead').getByRole('button', { name }).click({ timeout: 2_000 });
  } catch {
    return null;
  }
  const until = Date.now() + 3_000;
  for (;;) {
    const s = await deskQueueShot(page);
    if (!s || s.total !== total) return null;
    if (s.index === want) return s;
    if (Date.now() > until) return null;
    await page.waitForTimeout(50);
  }
}

/**
 * Walks the queue from its first item and returns what each item showed; `stop` ends the walk on the item it accepts
 * (which stays shown). The queue is live: when it changes between two presses (an item answered, resumed or added, so
 * the total moves or a nav button goes) the walk starts again, a few times, then says what it last saw.
 */
async function walkDeskQueue(page: Page, stop?: (s: DeskQueueShot) => boolean): Promise<{ seen: DeskQueueShot[]; found: boolean }> {
  let last: DeskQueueShot[] = [];
  walk: for (let attempt = 0; attempt < 6; attempt++) {
    let s = await deskQueueShot(page);
    if (!s) return { seen: [], found: false };
    const total = s.total;
    while (s.index > 1) {
      const moved = await deskQueueStep(page, 'Previous item', s.index - 1, total);
      if (!moved) continue walk;
      s = moved;
    }
    const seen = [s];
    last = seen;
    if (stop?.(s)) return { seen, found: true };
    while (s.index < total) {
      const moved = await deskQueueStep(page, 'Next item', s.index + 1, total);
      if (!moved) continue walk;
      s = moved;
      seen.push(s);
      if (stop?.(s)) return { seen, found: true };
    }
    // the queue as it stood at the end is the queue that was walked
    const end = await deskQueueShot(page);
    if ((end?.total ?? 0) !== total) continue;
    return { seen, found: false };
  }
  throw new Error(`the Desk queue kept changing while it was read; last walk saw ${JSON.stringify(last.map(shotLine))}`);
}

/**
 * Moves through the queue until the item titled `title` (and, when given, showing `text`) is shown. The queue fills
 * from several reads, so a walk that does not find it is repeated for a few seconds; the failure lists what was shown.
 */
export async function findDeskItem(page: Page, title: string, text?: string): Promise<void> {
  // textContent, not innerText: the eyebrow is upper-cased by CSS, and innerText follows the CSS
  await expect(deskQueueCount(page)).toHaveText(/^Needs you · \d+ of \d+$/);
  const until = Date.now() + 10_000;
  let seen: DeskQueueShot[] = [];
  let error = '';
  for (;;) {
    try {
      const walked = await walkDeskQueue(page, (s) => s.title === title && (!text || s.text.includes(text)));
      if (walked.found) return;
      seen = walked.seen;
      error = '';
    } catch (e) {
      error = String(e);
    }
    if (Date.now() > until) break;
    await page.waitForTimeout(500);
  }
  throw new Error(
    `no Desk queue item "${title}"${text ? ' showing "' + text + '"' : ''}; the queue showed ${JSON.stringify(seen.map(shotLine))}${error ? '; last read failed: ' + error : ''}`,
  );
}

/** The visible text of every item in the Desk queue, walked from the first (empty when nothing needs you). */
export async function deskQueueTexts(page: Page): Promise<string[]> {
  return (await walkDeskQueue(page)).seen.map((s) => s.text);
}

/**
 * Waits until no shown queue item contains `text` and returns the queue as last read. A read that fails is tried
 * again, and the failure says what the queue showed and the last read error, so a stale item and a helper error
 * cannot be told apart only by a time-out.
 */
export async function expectNoDeskItem(page: Page, text: string, timeout = 20_000): Promise<string[]> {
  const until = Date.now() + timeout;
  let seen: string[] = [];
  let error = '';
  let reads = 0;
  for (;;) {
    try {
      seen = await deskQueueTexts(page);
      reads++;
      error = '';
      if (!seen.some((x) => x.includes(text))) return seen;
    } catch (e) {
      error = String(e);
    }
    if (Date.now() > until) break;
    await page.waitForTimeout(500);
  }
  throw new Error(
    `the Desk queue still shows an item with "${text}" after ${timeout} ms (${reads} complete reads). ` +
      `Shown as last read: ${JSON.stringify(seen.map((x) => x.slice(0, 200)))}` +
      (error ? `; last read failed: ${error}` : ''),
  );
}

/**
 * Live access step 2 needs one closed and reconciled paper trade. Runs one through the UI only when the server says
 * the step is not done, so a spec that needs it still runs on its own. Slow (research + 23 bars): give the test time.
 */
export async function ensureClosedPaperTrade(page: Page, t: TestInfo): Promise<void> {
  if (step(await liveAccess(page), 'paper_proof').done) return;
  await setBook(page, 'Paper');
  const run = await startRecordedRun(page, t);
  await waitRunStatus(page, run.displayId, 'Review ready', 120_000);
  await approvePaper(page);
  await setSpeed(page, 4);
  await waitRunStatus(page, run.displayId, 'Closed', 120_000);
  // the Room opens the receipt of a run that closes in front of you
  await expect(dialogTitle(page)).toHaveText(run.displayId + ' · Closed', { timeout: 20_000 });
  await closeDialog(page);
  await expect
    .poll(async () => step(await liveAccess(page), 'paper_proof').done, { timeout: 30_000, ...SERVER_POLL, message: 'live access step 2 (paper proof) done' })
    .toBe(true);
}

/** Live access steps 1, 3 and 4 through their forms, whichever are not done yet (step 2 must be done). */
export const LIVE_INPUT = { alias: 'Main live account', ref: 'vault:broker/alpaca-live', capital: '1000.00', loss: '10.00', stress: '25.00', dayLoss: '50.00' };

export async function saveLiveSteps(page: Page): Promise<void> {
  await nav(page, 'golive');
  let access = await liveAccess(page);
  if (!step(access, 'broker').done) {
    const form = page.locator('#liveBrokerForm');
    await form.locator('select[name="broker"]').selectOption('Alpaca');
    await form.getByLabel('Account alias').fill(LIVE_INPUT.alias);
    await form.getByLabel('Credential reference').fill(LIVE_INPUT.ref);
    const mark = await toastMark(page);
    await form.getByRole('button', { name: 'Save connection' }).click();
    await expectToast(page, mark, 'Saved');
    access = await liveAccess(page);
  }
  expect(step(access, 'paper_proof').done, 'live access step 2 needs a closed paper trade').toBe(true);
  if (!step(access, 'limits').done) {
    const form = page.locator('#liveLimitsForm');
    await form.getByLabel('Live allocation · USD').fill(LIVE_INPUT.capital);
    await form.getByLabel('Planned loss per trade · USD').fill(LIVE_INPUT.loss);
    await form.getByLabel('Gap stress limit · USD').fill(LIVE_INPUT.stress);
    await form.getByLabel('Daily loss ceiling · USD').fill(LIVE_INPUT.dayLoss);
    const mark = await toastMark(page);
    await form.getByRole('button', { name: 'Save live limits' }).click();
    await expectToast(page, mark, 'Saved');
  }
  if (!step(access, 'authority').done) {
    const form = page.locator('#liveAuthForm');
    await form.locator('select[name="authority"]').selectOption({ label: 'Review every proposal' });
    await form.locator('select[name="expiry"]').selectOption({ label: 'At the end of this session' });
    const mark = await toastMark(page);
    await form.getByRole('button', { name: 'Save authority' }).click();
    await expectToast(page, mark, 'Saved');
  }
}

/** The step of the Live access stepper by its heading. */
export const liveStep = (page: Page, title: string) => page.locator('#main .stepper .step').filter({ has: page.getByRole('heading', { name: title, exact: true }) });

/** The locked-live banner above a screen of the live book. */
export const lockedBanner = (page: Page) => page.locator('#main .attn-item').filter({ hasText: 'Live trading is locked' });

export { randomUUID };
