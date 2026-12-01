/**
 * T1 shard S6 (real stack): live gating and reject paths of the Desk and Agent Room.
 * Cases R-10, R-11, R-12, R-13, R-15, R-17 of docs/superpowers/specs/ennead7/tests/T1-desk-room-e2e.md section 6.
 *
 * Alpaca live has NEVER been exercised against the real service, and this stack cannot stub it (the venue host is a
 * constant in crates/brokers/src/alpaca.rs): no live decision can exist here. R-12 is therefore skipped, and R-10,
 * R-11 and R-17 prove the fail-closed side only: every live attempt is refused and writes nothing.
 *
 *   STACK_STATE_DIR=$PWD/.stack-state/t1-s6 tests/ui-parity/stack.sh test e2e/stack/t1-71-live-reject.spec.ts --output <dir>
 *
 * Rulings (03-rulings.md): a stale terms_digest is 412 PRECONDITION_FAILED with `current` (not 409); the same
 * Idempotency-Key with a different plan_override is 409 IDEMPOTENCY_CONFLICT. Runs are started through the API on the
 * mandate pinned to event-continuation@5 (the one stack.sh creates), at the instant pace.
 */
import { execFileSync } from 'node:child_process';
import type { Page, TestInfo } from '@playwright/test';
import {
  accounts,
  call,
  expect,
  get,
  idem,
  LIVE_ONLY,
  lockedBanner,
  liveAccess,
  nav,
  note,
  OFF_ONLY,
  open,
  randomUUID,
  response,
  selectRun,
  SERVER_POLL,
  setBook,
  setRoomView,
  test,
  toastMark,
  expectToast,
  TERMINAL,
} from './stack';
import { expectNoLiveOrderClaims } from './live';

const PHASE_LIVE = process.env.STACK_PHASE === 'live' || process.env.STACK_LIVE_FLAG === '1';

interface Pending {
  run_id: string;
  display_id: string;
  decision_id: string;
}

/** The paper mandate on Target 2 (event-continuation@5) that stack.sh created. */
async function t2Mandate(page: Page): Promise<string> {
  const { paper } = await accounts(page);
  const items = (await get(page, `/v1/accounts/${paper}/mandates`)).items as { mandate_id: string; name: string; status?: string }[];
  const m = items.find((x) => /Target 2/.test(x.name)) ?? items[items.length - 1];
  return m.mandate_id;
}

/** Start a run on the T2 fixture and wait until its decision waits for the user. */
async function pendingRun(page: Page, t: TestInfo): Promise<Pending> {
  const mandate = await t2Mandate(page);
  const started = await call(
    page,
    'POST',
    `/v1/mandates/${mandate}/runs`,
    { variant: 'full_team', pace_mode: 'instant', trigger: 'manual', seed: 42, fixture: 'earnings-session-t2' },
    idem(),
  );
  expect(started.status, `startRun answered ${started.status}: ${JSON.stringify(started.json)}`).toBe(202);
  const run = started.json as { run_id: string; display_id: string; status: string };
  let decisionId = '';
  await expect
    .poll(
      async () => {
        const snap = await get(page, `/v1/runs/${run.run_id}/snapshot`);
        decisionId = snap.decision?.status === 'pending_approval' && snap.run?.status === 'Review ready' ? snap.decision.decision_id : '';
        return decisionId;
      },
      { timeout: 120_000, ...SERVER_POLL, message: `run ${run.display_id} reaches a pending decision` },
    )
    .not.toBe('');
  note(t, 'pending run', `${run.display_id} (${run.run_id}) decision ${decisionId}`);
  return { run_id: run.run_id, display_id: run.display_id, decision_id: decisionId };
}

/** Drive an approved run to its end so its position never blocks the next approval (OUTSTANDING_ORDER). */
async function finish(page: Page, run: Pending): Promise<void> {
  await call(page, 'POST', `/v1/runs/${run.run_id}/clock`, { action: 'resume' });
  await call(page, 'POST', `/v1/runs/${run.run_id}/clock`, { action: 'speed', speed: 4 });
  await expect
    .poll(async () => ((await get(page, `/v1/runs/${run.run_id}`)).status as string), { timeout: 120_000, ...SERVER_POLL })
    .toMatch(TERMINAL);
}

interface Decision {
  proposal_digest: string;
  expires_at: string;
  proposal: { account_id: string; environment: string };
}
const decisionOf = (page: Page, id: string): Promise<Decision> => get(page, `/v1/decisions/${id}`);
const planOptions = (page: Page, id: string) => get(page, `/v1/decisions/${id}/plan-options`);

async function approveBody(page: Page, id: string, override?: { stop_trigger: string; target2: string | null; terms_digest: string }, over: Record<string, unknown> = {}) {
  const d = await decisionOf(page, id);
  return {
    proposal_digest: d.proposal_digest,
    account_id: d.proposal.account_id,
    environment: d.proposal.environment,
    expires_at: d.expires_at,
    live_acknowledged: false,
    ...(override ? { plan_override: { stop_trigger: override.stop_trigger, target2: override.target2, terms_digest: override.terms_digest } } : {}),
    ...over,
  };
}

/** A non-crew, non-blocking grid point (the override a person would drag to). */
async function otherPoint(page: Page, id: string) {
  const o = await planOptions(page, id);
  expect(o.editable, 'the decision can be negotiated').toBe(true);
  const p = (o.points as { is_crew: boolean; blocking: boolean; stop_trigger: string; target2: string | null; terms_digest: string }[]).find(
    (x) => !x.is_crew && !x.blocking,
  );
  expect(p, 'the grid has a non-blocking point other than the crew').toBeTruthy();
  return p!;
}

/** Rows of desk.decision_amendment (the superuser reads the stack's own database; never desk_dev). */
function amendmentRows(): number {
  const db = process.env.STACK_DB;
  if (!db || !/^desk_ui_/.test(db)) throw new Error('STACK_DB is not a stack database: ' + db);
  const out = execFileSync('psql', ['-h', 'localhost', '-d', db, '-tAc', 'select count(*) from desk.decision_amendment'], { encoding: 'utf8' });
  return Number(out.trim());
}

const entryOrders = async (page: Page, runId: string) => {
  const { paper } = await accounts(page);
  const items = (await get(page, `/v1/accounts/${paper}/orders`)).items as { run_id: string; orders: { kind: string }[] }[];
  return items.filter((i) => i.run_id === runId).flatMap((i) => i.orders.filter((o) => o.kind === 'entry'));
};
const liveOrders = async (page: Page) => {
  const { live } = await accounts(page);
  return (await get(page, `/v1/accounts/${live}/orders`)).items as unknown[];
};

const callCard = (page: Page) => page.getByRole('region', { name: 'Decision for you' });
const stopHandle = (page: Page) =>
  page.locator('#roomLive').getByRole('button', { name: /^Stop at \d+\.\d{2}\. Drag, or use the up and down arrow keys, to change it\.$/ });

/** A live approval attempt that must fail closed: the paper decision's terms sent against the live account. */
async function liveApproveAttempt(page: Page, id: string, override?: { stop_trigger: string; target2: string | null; terms_digest: string }) {
  const { live } = await accounts(page);
  const body = await approveBody(page, id, override, { account_id: live, environment: 'live', live_acknowledged: true });
  return call(page, 'POST', `/v1/decisions/${id}/approve`, body, idem());
}

test.describe('S6 live gating and reject paths', () => {

  test('[T1][R-10] live book locked: lock UI and a live approve is refused, nothing is sent', { tag: OFF_ONLY }, async ({ page }, t) => {
    const access = await liveAccess(page);
    expect(access.operator_enabled).toBe(false);
    expect(access.live_ready).toBe(false);
    expect(access.blocked_reason, 'the server says why live is locked').toBeTruthy();

    await open(page, 'desk');
    await setBook(page, 'Live');
    await expect(lockedBanner(page)).toBeVisible();
    await expect(lockedBanner(page).locator('.t span')).toHaveText(access.blocked_reason);
    await nav(page, 'room');
    const mark = await toastMark(page);
    await page.locator('#main .roomtop').getByRole('button', { name: 'New research run' }).click();
    await expectToast(page, mark, 'Live trading is locked. Finish live access setup first.');
    await expect(callCard(page)).toHaveCount(0);

    // no live decision can exist while live is locked: the paper decision's terms sent against the live account
    const run = await pendingRun(page, t);
    const amendments = amendmentRows();
    const o = await otherPoint(page, run.decision_id);
    const refused = await liveApproveAttempt(page, run.decision_id, o);
    note(t, 'approve against the live account', `${refused.status} ${JSON.stringify(refused.json)}`);
    expect(refused.ok).toBe(false);
    expect([403, 409, 422]).toContain(refused.status);
    expect(amendmentRows(), 'a refused live approve writes no amendment').toBe(amendments);
    expect(await liveOrders(page)).toEqual([]);
    expect(await entryOrders(page, run.run_id)).toEqual([]);
    expect((await decisionOf(page, run.decision_id) as unknown as { status: string }).status).toBe('pending_approval');

    // approving the live account's run through the API: it has none
    const { live } = await accounts(page);
    const recorded = await call(page, 'GET', `/v1/accounts/${live}/runs`);
    expect(recorded.json.items).toEqual([]);
    await expectNoLiveOrderClaims(page);
  });

  test('[T1][R-11] operator flag on, live access incomplete: still locked, fails closed, paper negotiation unaffected', { tag: LIVE_ONLY }, async ({ page }, t) => {
    const access = await liveAccess(page);
    expect(access.operator_enabled, 'the flag is on in this phase').toBe(true);
    expect(access.live_ready, 'access steps are incomplete: not ready').toBe(false);
    expect(access.unlocked).toBe(false);
    expect(access.blocked_reason).toBeTruthy();
    note(t, 'live-access', JSON.stringify({ operator_enabled: access.operator_enabled, live_ready: access.live_ready, blocked_reason: access.blocked_reason }));

    await open(page, 'desk');
    await setBook(page, 'Live');
    await expect(lockedBanner(page)).toBeVisible();
    const mark = await toastMark(page);
    await nav(page, 'room');
    await page.locator('#main .roomtop').getByRole('button', { name: 'New research run' }).click();
    await expectToast(page, mark, 'Live trading is locked. Finish live access setup first.');

    const run = await pendingRun(page, t);
    const amendments = amendmentRows();
    const o = await otherPoint(page, run.decision_id);
    const refused = await liveApproveAttempt(page, run.decision_id, o);
    note(t, 'live approve with the flag on, access incomplete', `${refused.status} ${JSON.stringify(refused.json)}`);
    expect(refused.ok).toBe(false);
    expect(amendmentRows()).toBe(amendments);
    expect(await liveOrders(page)).toEqual([]);
    // recorded runs in the live account are refused too
    const { live } = await accounts(page);
    const live_run = await call(page, 'POST', `/v1/mandates/${await liveMandateOrNone(page, live)}/runs`, { variant: 'full_team', pace_mode: 'instant', trigger: 'manual', seed: 42, fixture: 'earnings-session' }, idem());
    note(t, 'recorded live run', `${live_run.status}`);
    expect(live_run.ok).toBe(false);

    // the paper book still negotiates: the Stop handle moves and Approve stays available
    await setBook(page, 'Paper');
    await open(page, 'room');
    await selectRun(page, run.display_id);
    await setRoomView(page, 'Live');
    await expect(callCard(page).getByRole('button', { name: /^Approve paper order/ })).toBeEnabled({ timeout: 20_000 });
    const before = (await stopHandle(page).getAttribute('aria-label')) ?? '';
    await stopHandle(page).focus();
    await page.keyboard.press('ArrowUp');
    await expect.poll(async () => (await stopHandle(page).getAttribute('aria-label')) ?? '').not.toBe(before);
    await page.getByRole('button', { name: 'Reset to the crew’s plan' }).click();
    // the live book Approve cannot be exercised: the live book has no decision (no live run can exist while locked)
    await expectNoLiveOrderClaims(page);
  });

  test('[T1][R-12] complete live access and approve through Review live order (Alpaca live stub)', { tag: LIVE_ONLY }, async () => {
    test.skip(true, 'This stack cannot stub Alpaca live (the live host is a constant in crates/brokers/src/alpaca.rs, no base-url override); the real service must never be contacted. Unlock fails closed here (see 81-live-on.spec.ts).');
  });

  test('[T1][R-13] stale terms: 412 PRECONDITION_FAILED with current, no order, second click with the new digest succeeds', async ({ page }, t) => {
    test.setTimeout(240_000);
    const run = await pendingRun(page, t);
    const amendments = amendmentRows();

    // API: a stale terms_digest of a real grid point is 412 with the fresh point
    const o = await otherPoint(page, run.decision_id);
    const stale = 'sha256:' + '0'.repeat(64);
    const bad = await call(page, 'POST', `/v1/decisions/${run.decision_id}/approve`, await approveBody(page, run.decision_id, { stop_trigger: o.stop_trigger, target2: o.target2, terms_digest: stale }), idem());
    note(t, 'stale digest via API', `${bad.status} ${JSON.stringify(bad.json).slice(0, 300)}`);
    expect(bad.status).toBe(412);
    expect(bad.json.code).toBe('PRECONDITION_FAILED');
    expect(bad.json.current?.terms_digest, 'body.current is the fresh PlanPoint').toBe(o.terms_digest);
    expect(await entryOrders(page, run.run_id)).toEqual([]);
    expect(amendmentRows()).toBe(amendments);

    // UI: draft a point, make the digest stale on its way, click Approve
    await open(page, 'room');
    await selectRun(page, run.display_id);
    await setRoomView(page, 'Live');
    const card = callCard(page);
    await expect(card.getByRole('button', { name: /^Approve paper order/ })).toBeEnabled({ timeout: 20_000 });
    const before = (await stopHandle(page).getAttribute('aria-label')) ?? '';
    await stopHandle(page).focus();
    await page.keyboard.press('ArrowUp');
    await expect.poll(async () => (await stopHandle(page).getAttribute('aria-label')) ?? '').not.toBe(before);
    await expect(card.locator('.draghint')).toContainText('You changed the crew’s plan.');
    await expect(card.getByRole('button', { name: /^Approve paper order/ })).toBeEnabled();

    let tampered = true;
    await page.route(/\/v1\/decisions\/[^/]+\/approve$/, async (route) => {
      if (!tampered) return route.continue();
      const body = route.request().postDataJSON();
      body.plan_override.terms_digest = stale;
      await route.continue({ postData: JSON.stringify(body) });
    });
    const [res1] = await Promise.all([
      response(page, 'POST', /^\/v1\/decisions\/[^/]+\/approve$/),
      card.getByRole('button', { name: /^Approve paper order/ }).click(),
    ]);
    const json1 = await res1.json();
    note(t, 'stale approve from the UI', `${res1.status()} ${JSON.stringify(json1).slice(0, 300)}`);
    expect(res1.status()).toBe(412);
    expect(json1.code).toBe('PRECONDITION_FAILED');
    expect(json1.current?.terms_digest).toBeTruthy();
    await expect(card.locator('.notice.bad')).toBeVisible();
    note(t, 'Notice after 412', (await card.locator('.notice.bad').innerText()).replace(/\s+/g, ' '));
    expect(await entryOrders(page, run.run_id), 'no order after the 412').toEqual([]);
    expect(amendmentRows()).toBe(amendments);

    // second click, untampered: the fresh digest is sent and the approval succeeds
    tampered = false;
    const [res2] = await Promise.all([
      response(page, 'POST', /^\/v1\/decisions\/[^/]+\/approve$/),
      card.getByRole('button', { name: /^Approve paper order/ }).click(),
    ]);
    note(t, 'second approve', `${res2.status()} ${JSON.stringify(await res2.json().catch(() => ({}))).slice(0, 200)}`);
    expect(res2.request().postDataJSON().plan_override.terms_digest).toBe(json1.current.terms_digest);
    expect(res2.status()).toBe(200);
    await expect.poll(async () => (await entryOrders(page, run.run_id)).length, { timeout: 30_000, ...SERVER_POLL }).toBe(1);
    expect(amendmentRows()).toBe(amendments + 1);
    await finish(page, run);
  });

  test('[T1][R-15] two tabs on one pending run: one order; the same key with a different override is 409 IDEMPOTENCY_CONFLICT', async ({ page }, t) => {
    test.setTimeout(300_000);
    const run = await pendingRun(page, t);
    const b = await page.context().newPage();
    try {
      await open(page, 'room');
      await selectRun(page, run.display_id);
      await setRoomView(page, 'Live');
      await open(b, 'room');
      await selectRun(b, run.display_id);
      await setRoomView(b, 'Live');
      await expect(callCard(page).getByRole('button', { name: /^Approve paper order/ })).toBeEnabled({ timeout: 20_000 });
      await expect(callCard(b).getByRole('button', { name: /^Approve paper order/ })).toBeEnabled({ timeout: 20_000 });

      // tab A approves
      const [a] = await Promise.all([
        response(page, 'POST', /^\/v1\/decisions\/[^/]+\/approve$/),
        callCard(page).getByRole('button', { name: /^Approve paper order/ }).click(),
      ]);
      expect(a.status(), 'tab A approves').toBe(200);
      await expect.poll(async () => (await entryOrders(page, run.run_id)).length, { timeout: 30_000, ...SERVER_POLL }).toBe(1);

      // tab B still shows the stale card: its Approve is answered by the server (replay, 409 or 410), never a 2nd order
      const approveB = callCard(b).getByRole('button', { name: /^Approve paper order/ });
      const stillOffered = await expect(approveB).toBeDisabled({ timeout: 10_000 }).then(() => false, async () => (await approveB.count()) > 0 && (await approveB.isEnabled()));
      if (stillOffered) {
        const bres = await Promise.all([
          b.waitForResponse((r) => r.request().method() === 'POST' && /^\/v1\/decisions\/[^/]+\/approve$/.test(new URL(r.url()).pathname), { timeout: 20_000 }),
          approveB.click({ timeout: 10_000 }),
        ]).then(([r]) => r, () => null);
        if (bres) {
          const bjson = await bres.json().catch(() => ({}));
          note(t, 'tab B approve', `${bres.status()} ${JSON.stringify(bjson).slice(0, 240)}`);
          expect([200, 409, 410, 422]).toContain(bres.status());
          if (bres.status() === 200) expect(bjson.replayed, 'a repeated approval is a replay').toBe(true);
        } else note(t, 'tab B', 'the click sent no request: the card was withdrawn as it was clicked');
      } else {
        note(t, 'tab B', 'its Approve was withdrawn by the live update after tab A approved (history shown)');
      }
      note(t, 'tab B #main', (await b.locator('#main').innerText({ timeout: 5_000 }).catch(() => '')).replace(/\s+/g, ' ').slice(0, 300));
      expect((await entryOrders(page, run.run_id)).length, 'exactly one entry order').toBe(1);
      await finish(page, run);
    } finally {
      await b.close();
    }

    // same Idempotency-Key, different override
    const run2 = await pendingRun(page, t);
    const amendments = amendmentRows();
    const key = randomUUID();
    const first = await call(page, 'POST', `/v1/decisions/${run2.decision_id}/approve`, await approveBody(page, run2.decision_id), { 'Idempotency-Key': key });
    expect(first.status, JSON.stringify(first.json)).toBe(200);
    const o = await otherPoint(page, run2.decision_id).catch(() => null);
    const stopOverride = { stop_trigger: o?.stop_trigger ?? '1.00', target2: o?.target2 ?? null, terms_digest: o?.terms_digest ?? 'sha256:' + 'a'.repeat(64) };
    const clash = await call(page, 'POST', `/v1/decisions/${run2.decision_id}/approve`, await approveBody(page, run2.decision_id, stopOverride), { 'Idempotency-Key': key });
    note(t, 'same key, different override', `${clash.status} ${JSON.stringify(clash.json).slice(0, 240)}`);
    expect(clash.status).toBe(409);
    expect(clash.json.code).toBe('IDEMPOTENCY_CONFLICT');
    const replay = await call(page, 'POST', `/v1/decisions/${run2.decision_id}/approve`, await approveBody(page, run2.decision_id), { 'Idempotency-Key': key });
    expect(replay.status).toBe(200);
    expect(replay.json.replayed).toBe(true);
    expect((await entryOrders(page, run2.run_id)).length).toBe(1);
    expect(amendmentRows(), 'the clashing override wrote no amendment').toBe(amendments);
    await finish(page, run2);
  });

  test('[T1][R-17] a refused live approve with a draft writes no amendment; the later legitimate approval writes exactly one', async ({ page }, t) => {
    test.setTimeout(240_000);
    expect(PHASE_LIVE === (await liveAccess(page)).operator_enabled, 'the phase and the server agree on the operator flag').toBe(true);
    const run = await pendingRun(page, t);
    const o = await otherPoint(page, run.decision_id);
    const before = amendmentRows();
    const refused = await liveApproveAttempt(page, run.decision_id, o);
    note(t, `refused live approve (phase ${PHASE_LIVE ? 'live' : 'off'})`, `${refused.status} ${JSON.stringify(refused.json).slice(0, 300)}`);
    expect(refused.ok).toBe(false);
    expect(amendmentRows(), 'zero new amendment rows').toBe(before);
    expect((await decisionOf(page, run.decision_id) as unknown as { status: string; amendment?: unknown }).status, 'decision state unchanged').toBe('pending_approval');
    expect(((await decisionOf(page, run.decision_id)) as unknown as { amendment?: unknown }).amendment ?? null).toBeNull();
    expect(await liveOrders(page)).toEqual([]);
    expect(await entryOrders(page, run.run_id)).toEqual([]);

    // the same decision, approved legitimately on the paper account with the same override
    const ok = await call(page, 'POST', `/v1/decisions/${run.decision_id}/approve`, await approveBody(page, run.decision_id, o), idem());
    expect(ok.status, JSON.stringify(ok.json)).toBe(200);
    expect(amendmentRows(), 'exactly one row after the legitimate approval').toBe(before + 1);
    await finish(page, run);
  });
});

async function liveMandateOrNone(page: Page, live: string): Promise<string> {
  const items = (await get(page, `/v1/accounts/${live}/mandates`)).items as { mandate_id: string }[];
  return items[0]?.mandate_id ?? '00000000-0000-0000-0000-000000000000';
}
