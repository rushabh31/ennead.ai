/**
 * Puts the reference or the app into a given state and reads it back.
 *
 *  reference  seed   : localStorage `ennead-desk-v3` is written before the page loads. The state shape is taken from the
 *                      mock's own `initial()` (read once per worker from the unmodified reference), then edited here.
 *  any target ui     : only the visible controls are used (theme button, Paper/Live switch). This is how the app is driven
 *                      (its state is server data) and it is what the reference-vs-itself run uses for its "app" side.
 *                      One exception: a page that IS the reference is first seeded with the app's paper book
 *                      (`alignPaperBook`, deviation `seed-paper-book-review`); the theme and the env are still clicked.
 */
import { expect, type Browser, type Page } from '@playwright/test';
import { FIXED_TIME, SUBJECT, appUrl, refUrl, urlOf, type Env, type Route, type Target, type Theme } from './env';
import type { Boxes, RawNode } from './normalize';
import { LANDMARKS } from './normalize';
import { applyOpsInPage, type Op } from './deviate';

/** The four skeleton roots (name -> selector), shared by the DOM capture and the deviation edits. */
export const ROOT_SELECTORS: Record<string, string> = { nav: '#nav', livestrip: '#livestrip', top: '.top', main: '#main', quicknav: '#quicknav' };

export const KEY = 'ennead-desk-v3';

export type RunStatus = 'Researching' | 'Review ready' | 'Accepted' | 'Partial fill' | 'Open' | 'Exiting' | 'Closed' | 'Declined' | 'Abstained';
const BAR: Record<RunStatus, number> = {
  Researching: 0, 'Review ready': 10, Accepted: 11, 'Partial fill': 12, Open: 13, Exiting: 20, Closed: 23, Declined: 10, Abstained: 6,
};

/**
 * The states of the Desk's autonomous panel (Ennead_10 `autoPanel(r)`, reference line 1279) that the reference shows from
 * its own state. It shows the panel only when nothing needs the person, so every state has an empty Desk queue.
 *   researching  the reference's own `initial()` book: mandate on Automatic execution, R-1042 Researching at bar 0
 *   cleared      the same run at bar 10: still "researching" (an automatic run asks nobody), latest event "Cleared to
 *                trade. Every limit you set was rechecked ... No approval is needed under this mandate."
 *   accepted     the same run at bar 11 (Accepted, nothing filled yet): "The crew sent an order for 40 KITE."
 *   managing     the same run at bar 13 (Open): "The crew holds 40 KITE and is managing it", "Flatten position"
 *   closed       the same run at bar 23 (Closed): "The crew closed KITE at ...", "See the receipt"; nothing is running
 *   abstained    an automatic run a gate stopped (the wide-spread session): "The crew passed on KITE. One of your limits..."
 *   declined     the review book after the person declined: "No trade was placed on KITE.", the Review mode pill and
 *                "Let the crew trade on its own"; nothing is running
 * `closed`, `abstained` and `declined` are the "nothing running" panel (no "Trading now" pill, "Start a new run"): the
 * reference always has a current run (`currentRun()`, line 807), so it has no panel without one.
 */
export const DESK_STATES = ['researching', 'cleared', 'accepted', 'managing', 'closed', 'abstained', 'declined'] as const;
export type DeskState = (typeof DESK_STATES)[number];
/** what each state's first paper run is at, on both pages (asserted before a cell compares) */
export const DESK_STATE_RUN: Record<DeskState, { status: RunStatus; bar: number; auto: boolean }> = {
  researching: { status: 'Researching', bar: 0, auto: true },
  cleared: { status: 'Researching', bar: 10, auto: true },
  accepted: { status: 'Accepted', bar: BAR.Accepted, auto: true },
  managing: { status: 'Open', bar: BAR.Open, auto: true },
  closed: { status: 'Closed', bar: BAR.Closed, auto: true },
  abstained: { status: 'Abstained', bar: BAR.Abstained, auto: true },
  declined: { status: 'Declined', bar: BAR.Declined, auto: false },
};
/** the reason of the reference's abstained run (its "Wide-spread session", line 1203) and of the mock world's */
export const WIDE_SPREAD_REASON = 'Spread of 24 bp exceeds the 15 bp ceiling.';

export interface ViewState {
  theme?: Theme;
  env?: Env;
  /** live.armed (live access completed). Only the reference can be seeded with it. */
  armed?: boolean;
  /** status of the first run of the PAPER book (the live book keeps its own Review ready run) */
  paperRun?: RunStatus;
  /** status of the first run of the LIVE book (default: its own Review ready run). Only the reference can be seeded with it. */
  liveRun?: RunStatus;
  /** also give the live access flow its first three answers (broker, limits, authority) */
  liveSteps?: boolean;
  /**
   * Keep the reference's own Ennead_10 paper book (mandate on Automatic execution, R-1042 Researching at bar 0).
   * Default false: the seeded reference gets the app's seeded book instead (see `alignPaperBook`).
   */
  paperAuto?: boolean;
  /** a state of the Desk's autonomous panel (paper book); see `DESK_STATES`. Seeded on the reference and on the app. */
  desk?: DeskState;
}

type AnyState = Record<string, any>;
let cachedInitial: Promise<AnyState> | undefined;

/** The mock's own `initial()`, evaluated in the unmodified reference. Cached per worker. */
export function referenceInitialState(browser: Browser): Promise<AnyState> {
  cachedInitial ??= (async () => {
    const ctx = await browser.newContext();
    try {
      const page = await ctx.newPage();
      await page.goto(refUrl());
      return (await page.evaluate(() => (globalThis as any).initial())) as AnyState;
    } finally {
      await ctx.close();
    }
  })();
  return cachedInitial;
}

export function applyRun(run: AnyState, status: RunStatus): void {
  run.status = status;
  run.bar = BAR[status];
  delete run.answer;
  if (['Accepted', 'Partial fill', 'Open', 'Exiting', 'Closed'].includes(status)) run.answer = 'approve';
  if (status === 'Declined') run.answer = 'decline';
}

/**
 * Deviation `seed-paper-book-review`: Ennead_10's `initial()` opens the paper book on "Automatic execution" with
 * R-1042 "Researching" at bar 0 (reference line 744-746). The server's seeded mandate is `review` with a proposal
 * waiting (crates/storage/src/seed.rs; round 3 ruling 2: the seeded mandate does not change), and the app shows
 * server data. So a SEEDED reference gets that same book: exactly the three fields Ennead_10 changed from Ennead_8.
 * The autonomous panel itself is compared in the browser from the reference's OWN automatic book: the structure cells
 * `[desk][theme][paper][width][auto-<state>]` and the `[desk auto]` flows (`DESK_STATES`, `ViewState.desk`); `paperAuto`
 * keeps that book for a spec that drives the reference through its UI.
 */
export function alignPaperBook(s: AnyState): void {
  const m = s.mandates?.[0];
  const r = s.runs?.[0];
  if (m) m.authority = 'Review every proposal';
  if (r) Object.assign(r, { status: 'Review ready', created: '2026-11-20T15:10:00Z', auto: false, bar: BAR['Review ready'] });
  if (r && Array.isArray(s.activity) && s.activity[0])
    Object.assign(s.activity[0], { time: '2026-11-20T15:10:00Z', message: r.id + ' · KITE proposal ready for review' });
}

/** Pure: initial state + view state -> the object stored under `ennead-desk-v3`. */
export function buildState(initial: AnyState, view: ViewState): AnyState {
  const s = structuredClone(initial);
  s.theme = view.theme ?? 'light';
  if (view.desk) {
    // the autonomous panel: the reference's own automatic book, moved the way its own `tick` moves an automatic run
    // (status and bar only, no answer); `declined` is the review book after a decline
    const { status, bar, auto } = DESK_STATE_RUN[view.desk];
    if (!auto) {
      alignPaperBook(s);
      applyRun(s.runs[0], status);
    } else {
      Object.assign(s.runs[0], { status, bar });
      if (status === 'Abstained') s.runs[0].reason = WIDE_SPREAD_REASON;
    }
    return s;
  }
  if (!view.paperAuto) alignPaperBook(s);
  if (view.paperRun) applyRun(s.runs[0], view.paperRun);
  if (view.liveRun) applyRun(s.other.runs[0], view.liveRun);
  if (view.liveSteps || view.armed) {
    Object.assign(s.live, { broker: 'Alpaca', alias: 'Main live account', ref: 'vault:broker/alpaca-live', limitsOk: true, authority: 'Review every proposal', expiry: 'At the end of this session' });
  }
  if (view.armed) s.live.armed = true;
  if (view.env === 'live') {
    // mirror the mock's switchEnv: the open book swaps with `other`
    const other = s.other;
    s.other = { runs: s.runs, mandates: s.mandates };
    s.runs = other.runs;
    s.mandates = other.mandates;
    s.env = 'live';
  }
  return s;
}

/** sessionStorage key of the app's mock world (src/main.tsx `persist`): the mock dev server restores its world from it */
export const WORLD_KEY = 'ennead-mock-world';
const cachedWorlds = new Map<DeskState, Promise<string>>();

/**
 * The app's mock world in a Desk state, as the JSON the mock dev server keeps under `ennead-mock-world`. The UI cannot
 * reach these states at a fixed bar (an automatic run moves on its own), so the world is moved through the mock's own
 * seam (`window.__deskMock.world`, src/main.tsx) and its own rules (`newRun`, `advance`, `decline`): the mandate's
 * authority is the server's `auto_paper`, and every figure the Desk then shows is what the mock server answers.
 * Built once per worker and state in a scratch page; a test page starts from it (see `openView`).
 */
export function appWorldState(browser: Browser, state: DeskState): Promise<string> {
  let cached = cachedWorlds.get(state);
  if (!cached) {
    cached = (async () => {
      const ctx = await browser.newContext();
      try {
        const page = await ctx.newPage();
        await page.goto(appUrl());
        await page.waitForFunction(() => !!(window as any).__deskMock?.world);
        return await page.evaluate(
          ([st, key, bar]) => {
            const mock = (window as any).__deskMock;
            const w = mock.world;
            const seeded = w.runsOf('paper')[0];
            if (st === 'declined') w.decline(seeded);
            else {
              // the reference's automatic book has one run, started under the automatic mandate
              const m = w.mandates.find((x: any) => x.env === 'paper');
              m.authority = 'auto_paper';
              w.runs.splice(w.runs.indexOf(seeded), 1);
              w.activity.splice(0, w.activity.length);
              const r = w.newRun(m, st === 'abstained' ? 'wide-spread-session' : w.fixture);
              if (st !== 'abstained') w.advance(r, bar);
            }
            w.save();
            const json = sessionStorage.getItem(key!);
            mock.dispose(); // stops the world's pace timer: nothing moves after the save
            if (!json) throw new Error('the mock world was not saved');
            return json;
          },
          [state, WORLD_KEY, DESK_STATE_RUN[state].bar] as const,
        );
      } finally {
        await ctx.close();
      }
    })();
    cachedWorlds.set(state, cached);
  }
  return cached;
}

/** What the first paper run of a seeded page is at: the reference's state, or the app's mock world. */
export async function firstPaperRun(page: Page, target: Target): Promise<{ status: string; bar: number; auto: boolean }> {
  if (target === 'ref' || SUBJECT === 'ref')
    return page.evaluate((key) => {
      const s = JSON.parse(localStorage.getItem(key)!);
      const r = s.env === 'live' ? s.other.runs[0] : s.runs[0];
      return { status: r.status, bar: r.bar, auto: !!r.auto };
    }, KEY);
  return page.evaluate(() => {
    const r = (window as any).__deskMock.world.runsOf('paper')[0];
    return { status: r.status, bar: r.bar, auto: !!r.auto };
  });
}

export interface OpenOptions {
  target: Target;
  route: Route;
  view?: ViewState;
  /** seed the reference's localStorage instead of clicking (reference only) */
  seed?: boolean;
  /** freeze Date (structural runs) or install a ticking fake clock (flows), or leave real time */
  clock?: 'fixed' | 'install' | 'none';
}

export async function openView(page: Page, o: OpenOptions): Promise<void> {
  const view = o.view ?? {};
  // The reference loads Inter / JetBrains Mono from Google Fonts. A page that has the web font and a page that is
  // still on the fallback differ by sub-pixels, so both sides run on the same system fallback, offline.
  await page.route(/^https:\/\/fonts\.(googleapis|gstatic)\.com\//, (route) => route.abort());
  if (view.desk) return openDeskState(page, o.target, o.route, view);
  if (o.clock !== 'none') {
    if (o.clock === 'install') await page.clock.install({ time: FIXED_TIME });
    else await page.clock.setFixedTime(FIXED_TIME);
  }
  // A page that IS the reference and is driven by its UI still starts on the app's seeded paper book (deviation
  // `seed-paper-book-review`): only that is seeded, the theme and the env are then clicked as on the app.
  const isReference = o.target === 'ref' || SUBJECT === 'ref';
  if (o.seed || isReference) {
    if (o.seed && o.target !== 'ref') throw new Error('only the reference can be seeded');
    const state = buildState(await referenceInitialState(page.context().browser()!), o.seed ? view : { paperAuto: view.paperAuto });
    await page.addInitScript(
      ([key, json]) => {
        if (!localStorage.getItem(key!)) localStorage.setItem(key!, json!);
      },
      [KEY, JSON.stringify(state)],
    );
  }
  await page.goto(urlOf(o.target) + '#' + o.route);
  await settle(page);
  if (!o.seed) await driveUi(page, view);
  await page.mouse.move(1, 1);
  await settle(page);
}

/**
 * The most fake time a Desk-state page may run: an automatic run moves one bar every 1250 ms on the reference
 * (`startStream`, line 1100) and on the mock server (world.ts `autoPace`, 100 ms steps), so both stay on their bar below it.
 */
const DESK_STATE_BUDGET_MS = 1200;

/**
 * Opens a page in a Desk state (`DESK_STATES`), on a clock that is paused before the page loads: the reference boots an
 * automatic run with its stream on ("Trading now", line 1542) and the mock server paces it, so with timers flowing both
 * would leave the bar between two reads. The reference is seeded (it is synchronous and needs no timer); the app starts
 * from the mock world of `appWorldState` and gets `DESK_STATE_BUDGET_MS` of fake time, in 100 ms steps, to finish its reads.
 */
async function openDeskState(page: Page, target: Target, route: Route, view: ViewState): Promise<void> {
  if (view.env === 'live' || view.armed || view.paperRun || view.liveRun || view.liveSteps) throw new Error('a Desk state is a paper-book state of its own');
  const isReference = target === 'ref' || SUBJECT === 'ref';
  await page.clock.install({ time: FIXED_TIME });
  await page.clock.pauseAt(FIXED_TIME);
  const browser = page.context().browser()!;
  const [key, json, store] = isReference
    ? [KEY, JSON.stringify(buildState(await referenceInitialState(browser), view)), 'localStorage' as const]
    : [WORLD_KEY, await appWorldState(browser, view.desk!), 'sessionStorage' as const];
  await page.addInitScript(
    ([k, j, st]) => {
      const s = st === 'localStorage' ? localStorage : sessionStorage;
      if (!s.getItem(k!)) s.setItem(k!, j!);
    },
    [key, json, store],
  );
  await page.goto(urlOf(target) + '#' + route);
  let spent = 0;
  // three identical consecutive reads of #main, 100 ms of real time apart; the app also gets fake time while it has budget
  const quiet = async () => {
    let prev = '';
    let same = 0;
    for (let i = 0; i < 80; i++) {
      const cur = await page.locator('#main').innerText().catch(() => '');
      same = cur && cur === prev && !cur.includes('Loading…') ? same + 1 : 0;
      if (same >= 2) return;
      prev = cur;
      if (!isReference && spent < DESK_STATE_BUDGET_MS) {
        await page.clock.runFor(100);
        spent += 100;
      }
      await page.waitForTimeout(100);
    }
    throw new Error('the page did not settle');
  };
  await page.locator('#main > *').first().waitFor({ state: 'visible', timeout: 5_000 }).catch(() => undefined);
  if (isReference) {
    // The reference paints once BEFORE it starts the stream of an automatic run (line 1542 runs after the first render),
    // so its first paint says "Paused" until the first tick repaints (deviation `desk-autopanel-live-pill`).
    // Leaving the screen and coming back repaints it with the stream on, at the same bar: its steady state.
    for (const r of [route === 'audit' ? 'settings' : 'audit', route]) {
      await page.evaluate((h) => (location.hash = h), r);
      await expect.poll(() => page.evaluate(() => location.hash)).toBe('#' + r);
    }
  }
  await quiet();
  if (!isReference && (view.theme ?? 'light') === 'dark') {
    await page.getByRole('button', { name: 'Switch to dark theme' }).click();
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
    await quiet();
  }
  await page.mouse.move(1, 1);
  await page.evaluate(() => document.fonts.ready.then(() => undefined));
}

/** Clicks the theme button and the Paper/Live switch until the page shows the wanted state. */
export async function driveUi(page: Page, view: ViewState): Promise<void> {
  const wantTheme = view.theme ?? 'light';
  const toDark = page.getByRole('button', { name: 'Switch to dark theme' });
  const toLight = page.getByRole('button', { name: 'Switch to light theme' });
  if (wantTheme === 'dark' && (await toDark.count())) await toDark.click();
  if (wantTheme === 'light' && (await toLight.count())) await toLight.click();
  if (view.env === 'live') {
    const live = page.getByRole('group', { name: 'Environment' }).getByRole('button', { name: 'Live' });
    if ((await live.getAttribute('aria-pressed')) !== 'true') await live.click();
    await expect(live).toHaveAttribute('aria-pressed', 'true');
  }
  if (view.armed || view.paperRun || view.liveRun || view.liveSteps) throw new Error('armed / paperRun / liveRun / liveSteps need seeding (reference only)');
}

export async function settle(page: Page): Promise<void> {
  // the reference's Agent Room has no h1, so wait for any content of #main
  // (a build that renders nothing there is a parity failure to report, not a harness timeout)
  await page.locator('#main > *').first().waitFor({ state: 'visible', timeout: 5_000 }).catch(() => undefined);
  await expect(page.locator('body')).not.toContainText('Loading…');
  await page.evaluate(() => document.fonts.ready.then(() => undefined));
  // two identical consecutive reads: async data in the app has landed
  let prev = '';
  for (let i = 0; i < 40; i++) {
    const cur = await page.locator('#main').innerText();
    if (cur === prev) return;
    prev = cur;
    await page.waitForTimeout(100);
  }
}

/** Browser-side copy of the four skeleton roots into plain objects. */
export async function captureRoots(page: Page): Promise<Record<string, RawNode | null>> {
  return page.evaluate((rootSelectors) => {
    const walk = (el: Element): any => {
      const node: any = { t: el.tagName.toLowerCase(), c: [...el.classList], a: {}, k: [] };
      for (const n of el.getAttributeNames()) node.a[n] = el.getAttribute(n) ?? '';
      if (node.t === 'svg') return node;
      for (const kid of el.childNodes) {
        if (kid.nodeType === 3) node.k.push(kid.nodeValue ?? '');
        else if (kid.nodeType === 1) {
          const tag = (kid as Element).tagName.toLowerCase();
          if (tag !== 'script' && tag !== 'style') node.k.push(walk(kid as Element));
        }
      }
      return node;
    };
    const roots: Record<string, any> = {};
    for (const [name, sel] of Object.entries(rootSelectors)) {
      const el = document.querySelector(sel);
      roots[name] = el ? walk(el) : null;
    }
    return roots;
  }, ROOT_SELECTORS);
}

/** Makes the deviations' changes in the live REFERENCE page, so boxes and screenshots compare the same thing. */
export async function applyOpsToPage(page: Page, ops: Op[]): Promise<number> {
  if (!ops.length) return 0;
  return page.evaluate(applyOpsInPage, { ops, selectors: ROOT_SELECTORS });
}

/** Document-relative boxes of the key landmarks; null when absent or not rendered. */
export async function captureBoxes(page: Page): Promise<Boxes> {
  const out: Boxes = {};
  for (const [name, sel] of Object.entries(LANDMARKS)) {
    const loc = page.locator(sel.replace(/ >> nth=.*$/, '')).nth(sel.includes('nth=-1') ? -1 : sel.includes('nth=1') ? 1 : 0);
    if (!(await loc.count())) {
      out[name] = null;
      continue;
    }
    out[name] = await loc.evaluate((el) => {
      const r = el.getBoundingClientRect();
      const cs = getComputedStyle(el);
      if (cs.display === 'none' || cs.visibility === 'hidden' || (r.width === 0 && r.height === 0)) return null;
      return { x: r.x + scrollX, y: r.y + scrollY, w: r.width, h: r.height };
    });
  }
  return out;
}

/** Sets the reference page's hard-coded texts to the mock world's (normalize.ts `REF_PAGE_TEXT`); returns the count. */
export async function applyRefPageText(page: Page, rules: readonly { re: string; to: string }[]): Promise<number> {
  return page.evaluate((rs) => {
    let n = 0;
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    for (let t = walker.nextNode(); t; t = walker.nextNode()) {
      let v = t.nodeValue ?? '';
      for (const r of rs) {
        const next = v.replace(new RegExp(r.re, 'g'), r.to);
        if (next !== v) {
          n++;
          v = next;
        }
      }
      if (v !== t.nodeValue) t.nodeValue = v;
    }
    return n;
  }, rules as { re: string; to: string }[]);
}

/** strategy-score-unscored on the reference page: the "Observed score" value cells at these document positions read "—". */
export async function applyUnscoredToPage(page: Page, indexes: number[]): Promise<number> {
  if (!indexes.length) return 0;
  return page.evaluate((ix) => {
    const cells = [...document.querySelectorAll('.row')]
      .filter((r) => r.children.length === 2 && (r.children[0]!.textContent ?? '').replace(/\s+/g, ' ').trim() === 'Observed score')
      .map((r) => r.children[1] as HTMLElement);
    let n = 0;
    for (const i of ix) {
      const c = cells[i];
      if (c) {
        c.textContent = '—';
        n++;
      }
    }
    return n;
  }, indexes);
}
