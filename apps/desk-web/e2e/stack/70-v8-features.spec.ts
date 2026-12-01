/**
 * Both phases. What Ennead_8 (docs/design/ennead-v8-reference.html; rulings in docs/superpowers/specs/ennead7/) adds
 * for a person, against the real backend: the Desk's "Needs you" queue with the call card, the Agent Room's Story,
 * Crew and Evidence views, plan negotiation (Stop, and Target 2 where the strategy has one), Ask the desk, and the phone layout.
 *
 * Each test that needs a waiting decision starts its own recorded-session run and brings it to Review ready; it only
 * reads it or changes the local draft (a plan draft lives in sessionStorage; nothing is sent), and the run is
 * declined afterwards. Nothing is approved here.
 */
import type { Page, TestInfo } from '@playwright/test';
import {
  accounts,
  call,
  dialog,
  dialogTitle,
  expect,
  findDeskItem,
  get,
  idem,
  nav,
  note,
  open,
  reload,
  roomViews,
  selectRun,
  setBook,
  setRoomView,
  startRecordedRun,
  susd,
  test,
  usd,
  waitRunStatus,
} from './stack';

/**
 * A paper run of this test, brought to Review ready through the UI (new-run dialog, recorded session). The tests do
 * not lean on the seed's R-1042: whether it waits for a decision on a given stack is not theirs to assume. The
 * afterEach declines it, so nothing is left waiting for the next spec.
 */
let mine: { run_id: string; display_id: string } | undefined;
async function pendingRun(page: Page, t: TestInfo): Promise<{ run_id: string; display_id: string }> {
  if (!page.url().startsWith('http')) await page.goto('/#desk');
  const run = await startRecordedRun(page, t);
  mine = { run_id: run.runId, display_id: run.displayId };
  await waitRunStatus(page, run.displayId, 'Review ready', 150_000);
  return mine;
}

test.afterEach(async ({ page }, t) => {
  if (!mine) return;
  const r = mine;
  mine = undefined;
  try {
    const snap = await get(page, `/v1/runs/${r.run_id}/snapshot`);
    const d = snap.decision;
    if (d?.status === 'pending_approval') {
      const res = await call(page, 'POST', `/v1/decisions/${d.decision_id}/decline`, {}, idem());
      note(t, 'clean-up', `${r.display_id} declined: ${res.status}`);
    } else note(t, 'clean-up', `${r.display_id} not waiting (${snap.run?.status}, decision ${d?.status})`);
  } catch (error) {
    note(t, 'clean-up failed', (error as Error).message.split('\n')[0]!);
  }
});

const askButton = (page: Page) => page.locator('header.top').getByRole('button', { name: /^Ask the desk/ });
const askThread = (page: Page) => page.locator('#askThread');
const lastAnswer = (page: Page) => askThread(page).locator('.aska').last();

async function ask(page: Page, question: string): Promise<void> {
  const n = await askThread(page).locator('.aska').count();
  await dialog(page).getByLabel('Ask the desk').fill(question);
  await dialog(page).getByRole('button', { name: 'Ask', exact: true }).click();
  await expect(askThread(page).locator('.askq').last()).toHaveText(question);
  await expect(askThread(page).locator('.aska')).toHaveCount(n + 1);
}

test('Desk "Needs you" raises the waiting paper decision with its reasons and the call card', async ({ page }, t) => {
  test.setTimeout(240_000);
  const r = await pendingRun(page, t);
  await open(page, 'desk');
  await findDeskItem(page, 'Approve or decline a paper order', r.display_id);
  const why = page.locator('#main .qitem section.card').filter({ has: page.getByRole('heading', { name: 'Why the crew wants this trade' }) });
  await expect(why).toBeVisible();
  await expect(why.locator('.cardhead small')).toContainText(r.display_id + ' · ');
  // the reasons are the run's own events (rationale_seqs), or the empty line when none are recorded
  await expect(why.locator('.feedmini, .empty').first()).toBeVisible();
  note(t, 'Desk reasons', (await why.innerText()).replace(/\s+/g, ' ').slice(0, 400));
  const card = page.locator('#main .qitem').getByRole('region', { name: 'Decision for you' });
  await expect(card).toBeVisible();
  await expect(card.getByRole('button', { name: /^Approve paper order/ })).toBeVisible();
  await expect(card.getByRole('button', { name: /^Decline/ })).toBeVisible();
  // "See it on the chart" opens the run in the Agent Room
  await why.getByRole('button', { name: 'See it on the chart' }).click();
  await expect(page).toHaveURL(/#room$/);
  await expect(page.locator('#main select[name="activeRun"]')).toHaveValue(r.run_id);
});

test('the live book Desk is all clear: nothing needs you there', async ({ page }) => {
  await open(page, 'desk');
  await setBook(page, 'Live');
  const clear = page.locator('#main section.card.clear');
  await expect(clear).toBeVisible();
  await expect(clear.locator('.pill.mint')).toContainText('All clear');
  await expect(clear.getByRole('heading', { level: 2, name: 'Nothing needs you right now.' })).toBeVisible();
  await expect(page.locator('#main .qhead')).toHaveCount(0);
  await expect(clear.getByRole('link', { name: 'Open Agent Room' })).toHaveAttribute('href', '#room');
});

test('Agent Room views: Story follows the trade, Crew shows the handoffs, Evidence lists what the decision rests on', async ({ page }, t) => {
  test.setTimeout(240_000);
  const r = await pendingRun(page, t);
  await open(page, 'room');
  await selectRun(page, r.display_id);
  await expect(roomViews(page).getByRole('button')).toHaveText(['Live', 'Story', 'Crew', 'Evidence']);

  await setRoomView(page, 'Story');
  await expect(page.getByRole('region', { name: 'Chart following the story' })).toBeVisible();
  const steps = page.locator('#main .storysteps .sstep');
  await expect(steps.first()).toBeVisible();
  const n = await steps.count();
  note(t, 'story steps', String(n));
  if (n > 1) {
    await steps.nth(1).click();
    await expect(steps.nth(1)).toHaveClass(/\bon\b/);
  }
  // a waiting decision is asked at the end of the story too
  await expect(page.locator('#main .storysteps').getByRole('region', { name: 'Decision for you' })).toBeVisible();

  await setRoomView(page, 'Crew');
  await expect(page.getByRole('heading', { name: 'How the crew is working' })).toBeVisible();

  await setRoomView(page, 'Evidence');
  await expect(page.getByRole('heading', { name: 'Everything this decision rests on' })).toBeVisible();
  const ev = await call(page, 'GET', `/v1/runs/${r.run_id}/evidence`);
  note(t, 'GET evidence', `${ev.status} ${JSON.stringify(ev.json).slice(0, 300)}`);
  expect(ev.ok, `GET /v1/runs/{id}/evidence answered ${ev.status}`).toBe(true);
  const cards = (ev.json.cards ?? ev.json.items ?? []) as unknown[];
  await expect(page.locator('#main .stat').filter({ hasText: 'Recorded so far' }).locator('b')).toHaveText(String(cards.length));

  await setRoomView(page, 'Live');
  await expect(page.locator('#roomLive')).toBeVisible();
  await expect(page.locator('#tplay')).toBeVisible();
});

test('plan negotiation: the handles move along the server grid, the call card follows the server terms, Reset restores', async ({ page }, t) => {
  test.setTimeout(240_000);
  const r = await pendingRun(page, t);
  const snap = await get(page, `/v1/runs/${r.run_id}/snapshot`);
  const decisionId = snap.decision?.decision_id;
  expect(decisionId, 'the waiting run has a decision').toBeTruthy();
  const res = await call(page, 'GET', `/v1/decisions/${decisionId}/plan-options`);
  expect(res.ok, `GET /v1/decisions/{id}/plan-options answered ${res.status}`).toBe(true);
  const grid = res.json as {
    editable: boolean;
    not_editable_reason: string | null;
    crew: Record<string, any>;
    bounds: { stop: unknown; target2: unknown | null };
    points: { stop_trigger: string; target2: string | null }[];
  };
  const crew = grid.crew;
  note(t, 'plan-options', JSON.stringify({ editable: grid.editable, reason: grid.not_editable_reason, bounds: grid.bounds, crew, points: grid.points.length }).slice(0, 800));
  const hasT2 = grid.bounds.target2 !== null;

  await open(page, 'room');
  await selectRun(page, r.display_id);
  const card = page.getByRole('region', { name: 'Decision for you' });
  // the terms are the server's crew point: risk against reward, the T1 reward and what follows T1 (a real second
  // target only for a strategy that has one, rulings §7: the seed run's event-continuation@3 has none)
  await expect(card.locator('.eyebrow').filter({ hasText: 'Risk against reward' })).toHaveText('Risk against reward · ' + crew.risk_reward_label);
  await expect(card.getByRole('img', { name: /^Planned loss \$[\d,]+\.\d{2} against / })).toBeVisible();
  const rest = crew.rest_kind === 'target2' ? ' · ' + susd(crew.reward_rest) + ' at T2' : crew.rest_kind === 'trailing_exit' ? ' · ' + susd(crew.reward_rest) + ' on the trailing exit' : '';
  await expect(card.locator('.row .pos')).toHaveText(susd(crew.reward_target1) + ' at T1' + rest);
  await expect(card.locator('.quad > div').filter({ hasText: 'Stop trigger' }).locator('b')).toHaveText(usd(crew.stop_trigger));

  const handle = (kind: 'Stop' | 'Target 2') =>
    page.locator('#roomLive').getByRole('button', { name: new RegExp(`^${kind} at \\d+\\.\\d{2}\\. Drag, or use the up and down arrow keys, to change it\\.$`) });
  const priceOf = async (kind: 'Stop' | 'Target 2') => ((await handle(kind).getAttribute('aria-label')) ?? '').match(/at (\d+\.\d{2})\./)?.[1] ?? '';
  if (!grid.editable) {
    await expect(handle('Stop')).toHaveCount(0);
    return;
  }
  await expect(card.locator('.draghint')).toContainText('Negotiate it');
  await expect(handle('Target 2')).toHaveCount(hasT2 ? 1 : 0);
  const stop0 = await priceOf('Stop');
  expect(stop0, 'the Stop handle starts at the crew stop').toBe(crew.stop_trigger);
  const stops = new Set(grid.points.map((p) => p.stop_trigger));

  try {
    await handle('Stop').focus();
    await page.keyboard.press('ArrowDown');
    await expect.poll(() => priceOf('Stop')).not.toBe(stop0);
    const stop1 = await priceOf('Stop');
    expect(stops.has(stop1), `the new stop ${stop1} is a point of the server grid`).toBe(true);
    await expect(card.locator('.draghint')).toContainText('You changed the crew’s plan.');
    await expect(card.locator('.quad > div').filter({ hasText: 'Stop trigger' }).locator('b')).toHaveText(usd(stop1));
    await expect(card.locator('.quad > div').filter({ hasText: 'Stop trigger' })).toContainText('crew proposed ' + usd(crew.stop_trigger));
    if (hasT2) {
      const t20 = await priceOf('Target 2');
      await handle('Target 2').focus();
      await page.keyboard.press('ArrowUp');
      await expect.poll(() => priceOf('Target 2')).not.toBe(t20);
      const t2s = new Set(grid.points.map((p) => p.target2));
      expect(t2s.has(await priceOf('Target 2')), 'the new target 2 is a point of the server grid').toBe(true);
    }

    // the draft is the person's, kept for the tab: a reload keeps it, and the Desk's call card shows it too
    await reload(page, 'room');
    await selectRun(page, r.display_id);
    await expect.poll(() => priceOf('Stop')).toBe(stop1);
    await nav(page, 'desk');
    await findDeskItem(page, 'Approve or decline a paper order', r.display_id);
    await expect(page.locator('#main .qitem .quad > div').filter({ hasText: 'Stop trigger' }).locator('b')).toHaveText(usd(stop1));
    await nav(page, 'room');
    await selectRun(page, r.display_id);
  } finally {
    const reset = card.getByRole('button', { name: 'Reset to the crew’s plan' });
    if (await reset.count()) await reset.click();
  }
  await expect(card.locator('.draghint')).toContainText('Negotiate it');
  await expect.poll(() => priceOf('Stop')).toBe(stop0);
});

test('Ask the desk: opens from the top bar and Ctrl K, answers screens, refuses to decide, lists what needs you', async ({ page }, t) => {
  test.setTimeout(240_000);
  // a decision of this test waits, so "What needs me?" has something to list
  await pendingRun(page, t);
  await open(page, 'desk');
  await askButton(page).click();
  await expect(dialogTitle(page)).toHaveText('Ask the desk');
  await expect(dialog(page)).toContainText('Answers are built from the recorded evidence of the current run.');
  await expect(dialog(page).locator('.chips .chipbtn')).toHaveText([
    'What needs me?',
    'Show me the news behind this',
    'What is my worst case right now?',
    'Why did you skip VLTA?',
    'Why this strategy?',
    'What did the Challenger say?',
    'How much have the models cost?',
    'Move the stop to 49.60',
  ]);
  await expect(dialog(page).getByLabel('Ask the desk')).toBeFocused();

  // never decides for you
  await ask(page, 'approve it');
  await expect(lastAnswer(page)).toContainText('I cannot approve or decline for you. That decision is always yours.');
  // help for anything it does not understand
  await ask(page, 'hello there');
  await expect(lastAnswer(page)).toContainText('I can answer from this run’s recorded evidence');
  // what needs me: the Desk's queue titles (the paper decision is waiting)
  await dialog(page).locator('.chips').getByRole('button', { name: 'What needs me?' }).click();
  await expect(lastAnswer(page)).toContainText('Approve or decline a paper order');
  // model costs of the current run
  await dialog(page).locator('.chips').getByRole('button', { name: 'How much have the models cost?' }).click();
  await expect(lastAnswer(page)).toContainText(/R-\d+ has used \$[\d,]+\.\d{2}/);
  note(t, 'Ask answers', (await askThread(page).innerText()).replace(/\s+/g, ' ').slice(0, 600));
  // a screen name answers with a link that goes there
  await ask(page, 'mandates');
  await expect(lastAnswer(page)).toContainText('Here you go:');
  await lastAnswer(page).getByRole('link', { name: 'Mandates' }).click();
  await expect(page).toHaveURL(/#mandates$/);
  await expect(dialog(page)).toBeHidden();

  // Ctrl K opens it from anywhere; Escape closes it and focus goes back
  await page.locator('#main h1').first().click();
  await page.keyboard.press('Control+k');
  await expect(dialogTitle(page)).toHaveText('Ask the desk');
  await page.keyboard.press('Escape');
  await expect(dialog(page)).toBeHidden();
});

test('phone layout: brand, Ask button, bottom navigation and the Room view switch at 390 px', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await open(page, 'desk');
  await expect(page.locator('header.top').getByRole('link', { name: 'Ennead home' })).toBeVisible();
  await expect(page.locator('header.top .cmd')).toBeHidden();
  await expect(page.locator('#topstats .chip.attn')).toBeHidden();
  await expect(page.getByRole('region', { name: 'Account at a glance' })).toBeVisible();

  // the floating Ask button opens Ask the desk and takes focus back on close
  const fab = page.locator('button.fab');
  await expect(fab).toBeVisible();
  await expect(fab).toHaveAccessibleName('Ask the desk');
  await fab.click();
  await expect(dialogTitle(page)).toHaveText('Ask the desk');
  await dialog(page).getByRole('button', { name: 'Close dialog' }).click();
  await expect(dialog(page)).toBeHidden();
  await expect(fab).toBeFocused();

  // bottom navigation: four screens and More
  const quick = page.getByRole('navigation', { name: 'Quick navigation' });
  await expect(quick).toBeVisible();
  await expect(quick.getByRole('link')).toHaveText([/^Desk$/, /^Ideas$/, /^Agents/, /^Positions$/]);
  await quick.getByRole('button', { name: 'More' }).click();
  await expect(dialogTitle(page)).toHaveText('All screens');
  await expect(dialog(page).locator('a.palitem')).toHaveCount(17);
  await dialog(page).locator('a.palitem', { hasText: 'Trade receipts' }).click();
  await expect(page).toHaveURL(/#receipts$/);
  await expect(dialog(page)).toBeHidden();

  // the Room on a phone: the view switch is four buttons under the run bar
  await quick.getByRole('link', { name: 'Agents' }).click();
  await expect(page).toHaveURL(/#room$/);
  await expect(roomViews(page).getByRole('button')).toHaveCount(4);
  for (const b of await roomViews(page).getByRole('button').all()) await expect(b).toBeVisible();
});
