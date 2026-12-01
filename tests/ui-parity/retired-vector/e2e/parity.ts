/** Shared steps of the prototype (baseline) and app (comparison) projects. */
import { expect, type Locator, type Page, type Response, type TestInfo } from '@playwright/test';
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { BASELINES, RESULTS } from './env';

export const VIEWPORTS = [
  { width: 1440, height: 900 },
  { width: 1024, height: 768 },
  { width: 390, height: 844 },
];

export const isPrototype = (info: TestInfo) => info.project.name === 'prototype';

/** Plan F.6: the only strings that differ. Applied to the prototype, so that no screen needs a mask. */
const REPLACEMENTS: [string, string][] = [
  ['Local prototype', 'Local install'],
  ['This browser', 'Local PostgreSQL'],
  ['Preferences for this browser workspace.', 'Preferences for this workspace.'],
  [
    'Prototype connections are local configuration records. Use a vault reference or a temporary demo key. Connection checks validate the fixture configuration offline.',
    'Connections are stored by the local desk. Use a vault reference or a temporary session key held in server memory. Connection checks validate the fixture configuration offline.',
  ],
  // fix wave CA-29: the equity curve is real history, so it is no longer labelled illustrative
  // (tests/ui-parity/DEVIATIONS.md)
  ['Illustrative history · USD', 'History · USD'],
];

/**
 * Fix wave CA-29: the shots that show the equity plot, where the desk draws real history and the
 * prototype an invented curve. Only the plot's own box is masked (tests/ui-parity/DEVIATIONS.md).
 */
const PLOT_SHOTS = /^(desk|performance)-\d+$/;
/**
 * The Desk plot also shows below this dialog. A mask box would paint over the dialog's own buttons,
 * so the plot is made invisible instead (its space stays).
 */
const PLOT_BEHIND_DIALOG = 'dialog-mode-390';

/** Elements the design adds inside dialogs; the prototype has none, so they are taken out of the shot. */
const ADDITIVE =
  '#dialogBody details:has(> summary:text-is("Score inputs and alternatives")), #dialogBody details:has(> summary:text-is("Advanced risk controls"))';

export async function open(page: Page, info: TestInfo, route: string): Promise<void> {
  if (isPrototype(info)) {
    await page.clock.install({ time: new Date('2026-11-20T15:10:00Z') });
    await page.goto(info.project.use.baseURL + '#' + route);
    return settled(page);
  }
  // the desk allows 300 requests a minute: a suite of page loads must stay under it
  let limited = false;
  const watch = (response: Response) => (limited ||= response.status() === 429);
  page.on('response', watch);
  for (let attempt = 0; ; attempt++) {
    limited = false;
    await page.goto('about:blank');
    await page.goto('/#' + route);
    await settled(page);
    if (!limited || attempt === 5) break;
    await page.waitForTimeout(10_000);
  }
  page.off('response', watch);
  expect(limited, 'rate limited').toBe(false);
}

export async function settled(page: Page): Promise<void> {
  await expect(page.locator('#main h1')).toBeVisible();
  await expect(page.locator('body')).not.toContainText('Loading…');
  if (test_isApp(page)) await page.waitForLoadState('networkidle');
  await page.evaluate(() => document.fonts.ready.then(() => undefined));
}

const test_isApp = (page: Page) => page.url().startsWith('http');

/** Brings the prototype's text to the F.6 wording. A no-op for the app. */
export async function replaceCopy(page: Page, info: TestInfo): Promise<void> {
  if (!isPrototype(info)) return;
  await page.evaluate((pairs) => {
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (node.parentElement?.closest('script')) continue;
      let text = node.nodeValue ?? '';
      for (const [from, to] of pairs) text = text.replace(from, to);
      if (text !== node.nodeValue) node.nodeValue = text;
    }
  }, REPLACEMENTS);
}

async function hideAdditive(page: Page): Promise<void> {
  for (const el of await page.locator(ADDITIVE).all())
    await el.evaluate((node) => ((node as HTMLElement).style.display = 'none'));
}

/** Share of pixels that differ at all (stricter than the assertion's colour threshold); for the report. */
async function ratio(page: Page, expected: Buffer, actual: Buffer) {
  const scratch = await page.context().browser()!.newPage();
  try {
    return await scratch.evaluate(
      async ([a, b]) => {
        const load = async (data: string) =>
          createImageBitmap(await (await fetch('data:image/png;base64,' + data)).blob());
        const [x, y] = [await load(a!), await load(b!)];
        const width = Math.max(x.width, y.width),
          height = Math.max(x.height, y.height);
        const pixels = (image: ImageBitmap) => {
          const context = new OffscreenCanvas(width, height).getContext('2d')!;
          context.drawImage(image, 0, 0);
          return context.getImageData(0, 0, width, height).data;
        };
        const p = pixels(x),
          q = pixels(y);
        let differing = 0;
        for (let i = 0; i < p.length; i += 4)
          if (p[i] !== q[i] || p[i + 1] !== q[i + 1] || p[i + 2] !== q[i + 2] || p[i + 3] !== q[i + 3]) differing++;
        return {
          ratio: differing / (width * height),
          size: x.width === y.width && x.height === y.height ? '' : `${x.width}x${x.height} vs ${y.width}x${y.height}`,
        };
      },
      [expected.toString('base64'), actual.toString('base64')],
    );
  } finally {
    await scratch.close();
  }
}

/** Writes the baseline (prototype) or compares with it (app). Soft, so that every screen is reported. */
export async function shot(page: Page, info: TestInfo, name: string, target?: Locator, fullPage = false) {
  await expect(page.locator('#toast')).toBeHidden();
  await replaceCopy(page, info);
  const mask = PLOT_SHOTS.test(name) ? [page.locator('svg.chart')] : [];
  if (name === PLOT_BEHIND_DIALOG)
    await page.locator('svg.chart').evaluate((plot) => ((plot as SVGElement).style.visibility = 'hidden'));
  if (!isPrototype(info)) {
    await hideAdditive(page);
    const baseline = resolve(BASELINES, name + '.png');
    if (existsSync(baseline)) {
      const options = { animations: 'disabled' as const, caret: 'hide' as const, mask };
      const actual = target ? await target.screenshot(options) : await page.screenshot({ ...options, fullPage });
      const result = await ratio(page, readFileSync(baseline), actual);
      mkdirSync(RESULTS, { recursive: true });
      if (result.ratio > 0) {
        mkdirSync(resolve(RESULTS, 'actual'), { recursive: true });
        writeFileSync(resolve(RESULTS, 'actual', name + '.png'), actual);
      }
      appendFileSync(resolve(RESULTS, 'ratios.jsonl'), JSON.stringify({ name, ...result }) + '\n');
    }
  }
  if (target) await expect.soft(target).toHaveScreenshot(name + '.png', { mask });
  else await expect.soft(page).toHaveScreenshot(name + '.png', { fullPage, mask });
}
