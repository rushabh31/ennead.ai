/**
 * Signs in once through the one-use setup link of the fresh install and saves the session for every test.
 *
 * desk-api owns `GET /setup?token=…` (services/desk-api/src/routes/identity.rs): it exchanges the token, answers 303
 * with the `desk_session` cookie (HttpOnly, SameSite=Strict, Path=/) and redirects to `/#desk`. The token works once,
 * so a saved session that still answers `GET /v1/me` is reused (a second run against `stack.sh up`).
 *
 * It also raises the daily model budget of the seeded paper mandates (see `MODEL_BUDGET`): every recorded run spends
 * from the mandate's per-day budget (storage::usage), and this suite starts several runs a day on the same mandate.
 */
import { request, type APIRequestContext } from '@playwright/test';
import { existsSync, readFileSync } from 'node:fs';
import { randomUUID } from 'node:crypto';
import { AUTH_STATE, PHASE_RAW, STACK_URL } from './paths';

/** USD per day per mandate; the seed has 3.00 and one fixture run costs under 1.00 of model spend */
const MODEL_BUDGET = '40.00';

const how = 'Run the suite through tests/ui-parity/stack.sh test (it starts the real backend and exports STACK_URL, STACK_SETUP_TOKEN_FILE, STACK_RUN_DIR and STACK_PHASE).';

async function signedIn(ctx: APIRequestContext): Promise<boolean> {
  return (await ctx.get('/v1/me')).ok();
}

export default async function globalSetup(): Promise<void> {
  if (!STACK_URL) throw new Error('STACK_URL is not set. ' + how);
  if (!AUTH_STATE) throw new Error('STACK_RUN_DIR is not set. ' + how);
  if (PHASE_RAW !== 'off' && PHASE_RAW !== 'live') throw new Error(`STACK_PHASE must be "off" or "live" (got ${String(PHASE_RAW)}). ` + how);

  let ctx: APIRequestContext | undefined;
  if (existsSync(AUTH_STATE)) {
    const saved = await request.newContext({ baseURL: STACK_URL, storageState: AUTH_STATE });
    if (await signedIn(saved)) ctx = saved;
    else await saved.dispose();
  }
  if (!ctx) {
    const tokenFile = process.env.STACK_SETUP_TOKEN_FILE;
    if (!tokenFile) throw new Error('STACK_SETUP_TOKEN_FILE is not set. ' + how);
    // `openssl rand -hex 32 >file` ends the token with a newline
    const token = readFileSync(tokenFile, 'utf8').trim();
    ctx = await request.newContext({ baseURL: STACK_URL });
    const res = await ctx.get('/setup?token=' + encodeURIComponent(token), { maxRedirects: 0 });
    if (res.status() !== 303)
      throw new Error(`GET /setup answered ${res.status()} (${(await res.text()).slice(0, 200)}). The setup link works once: start a fresh stack.`);
    if (!(await signedIn(ctx))) throw new Error('GET /v1/me is not 200 after the setup link: the session cookie did not take.');
  }

  // the stack must be the phase the suite was told it is
  const access = await ctx.get('/v1/live-access');
  if (!access.ok()) throw new Error(`GET /v1/live-access answered ${access.status()}: ${await access.text()}`);
  const operatorEnabled = (await access.json()).operator_enabled === true;
  if (operatorEnabled !== (PHASE_RAW === 'live'))
    throw new Error(`STACK_PHASE=${PHASE_RAW} but the server says operator_enabled=${operatorEnabled}: wrong stack for this phase.`);

  await ctx.storageState({ path: AUTH_STATE });
  await settleSeedRun(ctx);
  await raiseModelBudget(ctx);
  await ctx.dispose();
}

/**
 * The seed starts R-1042 on the seed mandate. Its research recomputes the proposal against the mandate revision it
 * pinned: a mandate edit while it researches makes it abstain ("STALE_SNAPSHOT: TERMS_MISMATCH … (mandate_revision,
 * policy_digest)", run 7, phase off). So the budget edit waits until R-1042 has left Researching (bounded).
 */
async function settleSeedRun(ctx: APIRequestContext): Promise<void> {
  try {
    const me = await (await ctx.get('/v1/me')).json();
    const paper = (me.accounts as { account_id: string; environment: string }[]).find((a) => a.environment === 'paper');
    if (!paper) return;
    const deadline = Date.now() + 180_000;
    for (;;) {
      const res = await ctx.get(`/v1/accounts/${paper.account_id}/runs`);
      const seed = res.ok() ? ((await res.json()).items as { display_id: string; status: string }[]).find((r) => r.display_id === 'R-1042') : undefined;
      if (res.ok() && (!seed || seed.status !== 'Researching')) {
        console.warn(`[stack] seed run R-1042: ${seed ? seed.status : 'absent'}`);
        return;
      }
      if (Date.now() > deadline) {
        console.warn('[stack] seed run R-1042 still researching after 180 s: editing the mandate anyway');
        return;
      }
      await new Promise((r) => setTimeout(r, 2_000));
    }
  } catch (error) {
    console.warn(`[stack] could not read the seed run: ${(error as Error).message}`);
  }
}

/** Same requests as the mandate form (PATCH with If-Match, then activate). A failure is reported, not fatal. */
async function raiseModelBudget(ctx: APIRequestContext): Promise<void> {
  try {
    const me = await (await ctx.get('/v1/me')).json();
    const paper = (me.accounts as { account_id: string; environment: string }[]).find((a) => a.environment === 'paper');
    if (!paper) throw new Error('no paper account in /v1/me');
    const list = await (await ctx.get(`/v1/accounts/${paper.account_id}/mandates`)).json();
    for (const m of list.items as Record<string, any>[]) {
      if (m.daily_model_budget === MODEL_BUDGET) continue;
      const patch = await ctx.patch(`/v1/mandates/${m.mandate_id}`, {
        headers: { 'If-Match': `"${m.revision}"` },
        data: {
          name: m.name,
          capital: m.capital,
          planned_loss: m.planned_loss,
          stress_limit: m.stress_limit,
          daily_loss: m.daily_loss,
          daily_model_budget: MODEL_BUDGET,
          strategy: m.strategy,
          authority: m.authority,
          policy: m.policy,
          reason: 'Stack suite: room for several runs a day',
        },
      });
      if (!patch.ok()) throw new Error(`PATCH mandate ${m.name}: ${patch.status()} ${await patch.text()}`);
      const saved = await patch.json();
      const act = await ctx.post(`/v1/mandates/${m.mandate_id}/activate`, {
        headers: { 'If-Match': `"${saved.revision}"`, 'Idempotency-Key': randomUUID() },
        data: { policy_digest: saved.policy_digest },
      });
      if (!act.ok()) throw new Error(`activate mandate ${m.name}: ${act.status()} ${await act.text()}`);
    }
  } catch (error) {
    console.warn(`[stack] could not raise the daily model budget (later runs may hit it): ${(error as Error).message}`);
  }
}
