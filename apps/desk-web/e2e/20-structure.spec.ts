/**
 * Structural parity: reference (seeded) vs subject (the app, or the reference again with PARITY_SUBJECT=ref, driven by UI).
 * One test per [route][theme][env][width]; env `live` is the locked live book. The Desk's autonomous panel adds
 * [desk][theme][paper][width][auto-<state>] (driver.ts `DESK_STATES`). Three soft checks per cell:
 *   dom    normalized skeleton of #nav, .top, #main, #quicknav      (e2e/normalize.ts documents the volatile allowlist)
 *   boxes  computed boxes of the landmarks, 3 px / 1 %
 *   pixels screenshot ratio of differing pixels <= PARITY_SHOT_RATIO (default 0.002); images saved under results/structure
 * The failing check names are added as test annotations (`dom`, `boxes`, `pixels`) for tests/ui-parity/summarize.mjs.
 */
import { expect, test } from '@playwright/test';
import { mkdirSync, writeFileSync, appendFileSync } from 'node:fs';
import { resolve } from 'node:path';
import {
  DESK_STATES, DESK_STATE_RUN, applyOpsToPage, applyRefPageText, applyUnscoredToPage, captureBoxes, captureRoots, firstPaperRun, openView,
  type DeskState,
} from './driver';
import { applyDeviations } from './deviate';
import { DEVIATIONS } from './deviations';
import { ENVS, RESULTS, ROUTES, SUBJECT, THEMES, WIDTHS, heightFor, type Env, type Route, type Theme } from './env';
import { REF_PAGE_TEXT, compareBoxes, firstDiff, maskUnscoredNotes, maskUnscoredScores, normalizeRoots, pixelRatio } from './normalize';
import { decodePng } from './png';

const MAX_RATIO = Number(process.env.PARITY_SHOT_RATIO ?? '0.002');
const STRICT_MONEY = process.env.PARITY_STRICT_MONEY === '1';
const OUT = resolve(RESULTS, 'structure');
const HIDE_TOAST = '#toast, #announce { visibility: hidden !important; }';

/**
 * One cell. `desk` is a state of the Desk's autonomous panel (driver.ts `DESK_STATES`): both pages are then seeded with
 * that state on a paused clock, and the cell first asserts that both are in it and show the panel, so a cell cannot pass
 * by comparing two queues.
 */
function cell(name: string, route: Route, theme: Theme, env: Env, width: number, desk?: DeskState): void {
        test(name, async ({ browser }, info) => {
          const opts = { viewport: { width, height: heightFor(width) }, locale: 'en-US', timezoneId: 'America/New_York' };
          const [rc, ac] = [await browser.newContext(opts), await browser.newContext(opts)];
          try {
            const [ref, app] = [await rc.newPage(), await ac.newPage()];
            const view = { theme, env, ...(desk ? { desk } : {}) };
            await Promise.all([
              openView(ref, { target: 'ref', route, view, seed: true, clock: 'fixed' }),
              openView(app, { target: 'app', route, view, seed: false, clock: 'fixed' }),
            ]);
            if (desk) {
              const want = DESK_STATE_RUN[desk];
              for (const [page, target] of [[ref, 'ref'], [app, 'app']] as const) {
                expect(await firstPaperRun(page, target), `${target}: the run of the '${desk}' state`).toMatchObject(want);
                await expect(page.locator('#main .deskq section.card.clear'), `${target}: the autonomous panel`).toHaveCount(1);
              }
            }

            const norm = { strictMoney: STRICT_MONEY };
            // Deviations (e2e/deviations.ts) change the REFERENCE (app-only ones the app, below); the harness self-check ignores them.
            let refRoots = await captureRoots(ref);
            if (SUBJECT === 'app') {
              const applied = applyDeviations(refRoots, DEVIATIONS, route, env);
              refRoots = applied.roots;
              if (applied.stale.length) info.annotations.push({ type: 'dom', description: applied.stale.join('\n') });
              expect.soft(applied.stale, 'stale deviation entries (they must match the reference)').toEqual([]);
              expect.soft(await applyOpsToPage(ref, applied.ops), 'deviation edits applied to the reference page').toBe(applied.ops.length);
              // normalizer-masked rows: the same text on the reference page, so wrapping (boxes, pixels) matches
              await applyRefPageText(ref, REF_PAGE_TEXT);
            }
            let appRoots = await captureRoots(app);
            if (SUBJECT === 'app') {
              // app-only deviations: additions the reference lacks, dropped from the app's skeleton and hidden on its page
              const own = applyDeviations(appRoots, DEVIATIONS, route, env, 'app');
              appRoots = own.roots;
              if (own.stale.length) info.annotations.push({ type: 'dom', description: own.stale.join('\n') });
              expect.soft(own.stale, 'stale app-only deviation entries (they must match the app)').toEqual([]);
              expect.soft(await applyOpsToPage(app, own.ops), 'app-only deviations hidden on the app page').toBe(own.ops.length);
              // deviation strategy-score-unscored: only the "Observed score" stat, only where the app has no score yet
              const masked = maskUnscoredScores(refRoots, appRoots);
              refRoots = maskUnscoredNotes(masked.roots, appRoots, masked.indexes.length > 0);
              await applyUnscoredToPage(ref, masked.indexes);
            }
            const refLines = normalizeRoots(refRoots, norm);
            const appLines = normalizeRoots(appRoots, norm);
            const dom = firstDiff(refLines, appLines);
            if (dom) info.annotations.push({ type: 'dom', description: dom });
            expect.soft(dom, 'DOM skeleton differs (- reference, + app)').toBe('');

            const boxes = compareBoxes(await captureBoxes(ref), await captureBoxes(app));
            if (boxes.length) info.annotations.push({ type: 'boxes', description: boxes.join('\n') });
            expect.soft(boxes, 'landmark boxes differ').toEqual([]);

            const shot = { fullPage: true, animations: 'disabled' as const, caret: 'hide' as const, style: HIDE_TOAST };
            const [a, b] = [await ref.screenshot(shot), await app.screenshot(shot)];
            const result = pixelRatio(decodePng(a), decodePng(b));
            mkdirSync(OUT, { recursive: true });
            appendFileSync(resolve(OUT, 'ratios.jsonl'), JSON.stringify({ name, ratio: result.ratio, size: result.sizeMismatch }) + '\n');
            const bad = result.ratio > MAX_RATIO;
            if (bad) {
              const base = resolve(OUT, name.replace(/[[\]]+/g, '-').replace(/^-|-$/g, ''));
              writeFileSync(base + '.reference.png', a);
              writeFileSync(base + '.app.png', b);
              info.annotations.push({ type: 'pixels', description: `${(result.ratio * 100).toFixed(3)}% differ ${result.sizeMismatch}` });
            }
            expect.soft(bad, `screenshot: ${(result.ratio * 100).toFixed(3)}% of pixels differ (max ${MAX_RATIO * 100}%) ${result.sizeMismatch}`).toBe(false);
          } finally {
            await rc.close();
            await ac.close();
          }
        });
}

for (const route of ROUTES)
  for (const theme of THEMES)
    for (const env of ENVS)
      for (const width of WIDTHS) cell(`[${route}][${theme}][${env}][${width}]`, route, theme, env, width);

// The Desk's autonomous panel (Ennead_10 `autoPanel`), paper book: every state the reference shows from its own state.
for (const desk of DESK_STATES)
  for (const theme of THEMES)
    for (const width of WIDTHS) cell(`[desk][${theme}][paper][${width}][auto-${desk}]`, 'desk', theme, 'paper', width, desk);
