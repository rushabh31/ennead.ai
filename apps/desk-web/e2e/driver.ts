/**
 * Puts the reference or the app into a given state and reads it back.
 *
 *  reference  seed   : localStorage `ennead-desk-v2` is written before the page loads. The state shape is taken from the
 *                      mock's own `initial()` (read once per worker from the unmodified reference), then edited here.
 *  any target ui     : only the visible controls are used (theme button, Paper/Live switch). This is how the app is driven
 *                      (its state is server data) and it is what the reference-vs-itself run uses for its "app" side.
 */
import { expect, type Browser, type Page } from '@playwright/test';
import { FIXED_TIME, refUrl, urlOf, type Env, type Route, type Target, type Theme } from './env';
import type { Boxes, RawNode } from './normalize';
import { LANDMARKS } from './normalize';
import { applyOpsInPage, type Op } from './deviate';

/** The four skeleton roots (name -> selector), shared by the DOM capture and the deviation edits. */
export const ROOT_SELECTORS: Record<string, string> = { nav: '#nav', livestrip: '#livestrip', top: '.top', main: '#main', quicknav: '#quicknav' };

export const KEY = 'ennead-desk-v2';

export type RunStatus = 'Researching' | 'Review ready' | 'Accepted' | 'Partial fill' | 'Open' | 'Exiting' | 'Closed' | 'Declined';
const BAR: Record<RunStatus, number> = {
  Researching: 0, 'Review ready': 10, Accepted: 11, 'Partial fill': 12, Open: 13, Exiting: 20, Closed: 23, Declined: 10,
};

export interface ViewState {
  theme?: Theme;
  env?: Env;
  /** live.armed (live access completed). Only the reference can be seeded with it. */
  armed?: boolean;
  /** status of the first run of the PAPER book (the live book keeps its own Review ready run) */
  paperRun?: RunStatus;
  /** also give the live access flow its first three answers (broker, limits, authority) */
  liveSteps?: boolean;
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

/** Pure: initial state + view state -> the object stored under `ennead-desk-v2`. */
export function buildState(initial: AnyState, view: ViewState): AnyState {
  const s = structuredClone(initial);
  s.theme = view.theme ?? 'light';
  if (view.paperRun) applyRun(s.runs[0], view.paperRun);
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
  if (o.clock !== 'none') {
    if (o.clock === 'install') await page.clock.install({ time: FIXED_TIME });
    else await page.clock.setFixedTime(FIXED_TIME);
  }
  if (o.seed) {
    if (o.target !== 'ref') throw new Error('only the reference can be seeded');
    const state = buildState(await referenceInitialState(page.context().browser()!), view);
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
  if (view.armed || view.paperRun || view.liveSteps) throw new Error('armed / paperRun / liveSteps need seeding (reference only)');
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
