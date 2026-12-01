/**
 * Both phases, after every spec that starts a run (a published routing can change later runs' model costs).
 * Model routing on the paper book: stage a preset, discard it, stage it again (kept after a reload), then test &
 * publish; the published routing is put back by publishing the preset that was in use.
 */
import type { Page } from '@playwright/test';
import { activityMark, expect, expectNewActivity, expectToast, get, note, open, reload, response, test, toastMark } from './stack';

const sumbar = (page: Page) => page.getByRole('region', { name: 'Routing summary' });
const stagedPill = (page: Page) => sumbar(page).locator('.pill', { hasText: /^\d+ staged changes?$/ });
const published = (page: Page) => sumbar(page).locator('.pill', { hasText: 'All agents published' });
const preset = (page: Page, label: string) => page.locator('#main .presets').getByRole('button', { name: new RegExp('^' + label) });

const summary = (page: Page) => get(page, '/v1/model-routing/summary?environment=paper');

async function stage(page: Page, key: string, label: string): Promise<number> {
  const mark = await toastMark(page);
  const [res] = await Promise.all([response(page, 'POST', new RegExp(`^/v1/model-routing/presets/${key}/stage$`)), preset(page, label).click()]);
  expect(res.ok(), `stageModelRoutingPreset ${key} answered ${res.status()}`).toBe(true);
  await expectToast(page, mark, `${label} routing staged. Publish to use it on new runs.`);
  const s = await summary(page);
  if (s.staged) await expect(stagedPill(page)).toHaveText(`${s.staged} staged change${s.staged > 1 ? 's' : ''}`);
  else await expect(published(page)).toBeVisible();
  return s.staged as number;
}

async function discard(page: Page): Promise<void> {
  const mark = await toastMark(page);
  const [res] = await Promise.all([response(page, 'POST', /^\/v1\/model-routing\/discard$/), sumbar(page).getByRole('button', { name: 'Discard' }).click()]);
  expect(res.ok(), `discardModelRouting answered ${res.status()}`).toBe(true);
  await expectToast(page, mark, 'Staged changes discarded');
  await expect(published(page)).toBeVisible();
}

/** Test & publish routing; returns the server's answer after checking the screen agrees with it. */
async function publish(page: Page): Promise<{ published: unknown[]; failed: { message: string }[] }> {
  const mark = await toastMark(page);
  const [res] = await Promise.all([
    response(page, 'POST', /^\/v1\/model-routing\/publish$/),
    sumbar(page).getByRole('button', { name: 'Test & publish routing' }).click(),
  ]);
  const body = await res.json().catch(() => ({}));
  expect(res.ok(), `publishModelRouting answered ${res.status()}: ${body?.message}`).toBe(true);
  if (body.failed?.length) {
    await expectToast(page, mark, body.failed[0].message);
    await expect(stagedPill(page)).toBeVisible();
  } else {
    const n = body.published.length;
    await expectToast(page, mark, `Fixture check passed. Routing published for ${n} agent${n > 1 ? 's' : ''}.`);
    await expect(published(page)).toBeVisible();
  }
  return body;
}

test('stage, discard, stage again, then test and publish a routing preset; the routing in use is put back', async ({ page }, t) => {
  test.setTimeout(180_000);
  const presets = (await get(page, '/v1/model-routing/presets?environment=paper')) as any;
  const list = (Array.isArray(presets) ? presets : presets.items) as { key: string; label: string }[];
  note(t, 'presets', list.map((p) => `${p.key}:${p.label}`).join(', '));
  await open(page, 'models');
  await expect(sumbar(page)).toBeVisible();
  if ((await summary(page)).staged) await discard(page);
  await expect(published(page)).toBeVisible();
  const cost = await sumbar(page).locator('.stat').first().innerText();
  note(t, 'routing summary at start', cost.replace(/\s+/g, ' '));

  // the preset in use stages nothing (it is the one to put back); the first one that differs is the one to try.
  // Each staged preset is discarded again: staging, then Discard, leaves every agent published.
  let inUse: { key: string; label: string } | undefined;
  let chosen: { key: string; label: string } | undefined;
  for (const p of list) {
    const n = await stage(page, p.key, p.label);
    if (n === 0) inUse ??= p;
    else {
      chosen ??= p;
      await discard(page);
    }
  }
  note(t, 'presets', `in use: ${inUse?.label ?? '(none matches)'}; chosen: ${chosen?.label ?? '(none stages a change)'}`);
  expect(chosen, 'a preset that differs from the routing in use').toBeTruthy();

  await reload(page, 'models');
  await expect(published(page)).toBeVisible();
  const before = await activityMark(page);

  const staged = await stage(page, chosen!.key, chosen!.label);
  await expect(page.locator('#main .mcard.dirty')).toHaveCount(staged);
  await expect(page.locator('#main .mcard.dirty .pill', { hasText: 'Staged' })).toHaveCount(staged);
  await reload(page, 'models');
  await expect(stagedPill(page)).toHaveText(`${staged} staged change${staged > 1 ? 's' : ''}`);

  const result = await publish(page);
  note(t, 'publish answer', JSON.stringify(result));
  try {
    await reload(page, 'models');
    if (result.failed?.length) await expect(stagedPill(page)).toBeVisible();
    else await expect(published(page)).toBeVisible();
    await expectNewActivity(page, t, before);
  } finally {
    // put the routing in use back
    await open(page, 'models');
    if ((await summary(page)).staged) await discard(page);
    if (!result.failed?.length && inUse) {
      const n = await stage(page, inUse.key, inUse.label);
      if (n) {
        const back = await publish(page);
        note(t, 'restore publish answer', JSON.stringify(back));
        if (back.failed?.length) await discard(page);
      }
    } else if (!result.failed?.length) note(t, 'restore', 'no preset matched the routing in use: the published routing stays changed');
  }
});
