import { describe, expect, it } from 'vitest';
import { api, apiX, operationIds, routes } from '../../api/client';
import { LIVE_LOCKED_GUARDS } from '../../api/types';
import { firstRun, ids, rejects, snapshotOf, useEnnead } from './helpers';

import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

const vectors = JSON.parse(readFileSync(resolve(__dirname, '../../../../../contracts/test-vectors/live-access.json'), 'utf8')) as { messages: Record<string, string> };
const MSG = vectors.messages;


/** paper trade -> closed, so the paper-proof step of live access passes */
async function closePaperTrade(mock: ReturnType<typeof useEnnead>) {
  const run = await firstRun('paper');
  await api.approveDecision({ decisionId: run.decision_id! }, {} as never);
  mock.advance(23);
}
async function completeLiveSteps() {
  await apiX.putLiveAccessBroker({ broker: 'Alpaca', alias: 'Main live account', ref: 'vault:broker/main' });
  await apiX.putLiveAccessLimits({ capital: '2050.00', planned_loss: '25.00', stress_limit: '55.00', daily_loss: '100.00' });
  return apiX.putLiveAccessAuthority({ authority: 'review', expiry: 'session' });
}

describe('mock server: coverage', () => {
  it('serves every operation of the contract', () => {
    const mock = useEnnead();
    expect(operationIds.filter((op) => !mock.handles(op))).toEqual([]);
    expect(Object.keys(routes).length).toBeGreaterThan(80);
  });
});

describe('mock server: live book and live access', () => {
  it('reads the locked live book', async () => {
    useEnnead();
    const me = await apiX.getMe();
    expect(me.accounts.find((a) => a.environment === 'live')).toMatchObject({ enabled: false, readable: true });
    const s = await apiX.getAccountSummary(ids.live);
    expect(s).toMatchObject({ environment: 'live', cash: '5000.00', equity: '5000.00', pending_approvals: 1 });
    const run = await firstRun('live');
    expect(run).toMatchObject({ display_id: 'L-2001', status: 'Review ready', environment: 'live' });
    const snap = await snapshotOf(run.run_id, 'live');
    expect(snap.live_authority).toBe(false);
    expect(snap.decision?.gate_message).toBe(MSG.no_connection);
    // the book is part of the read: the paper book cannot read a live run, nor the live book a paper one
    expect((await rejects(apiX.getRunSnapshot(run.run_id, 'paper'))).status).toBe(404);
    const paper = await firstRun('paper');
    expect((await rejects(apiX.getRunSnapshot(paper.run_id, 'live'))).status).toBe(404);
    expect((await api.listMandates({ accountId: ids.live })).items.map((m) => m.name)).toEqual(['Live · event-driven equities']);
    expect((await apiX.listOrders(ids.live)).items).toEqual([]);
    const la = await apiX.getLiveAccess();
    expect(la).toMatchObject({ account_id: ids.live, operator_enabled: true, unlocked: false, live_ready: false });
    expect(la.steps.map((s) => [s.key, s.done])).toEqual([['broker', false], ['paper_proof', false], ['limits', false], ['authority', false], ['unlock', false]]);
    expect(la.blocked_reason).toBe(MSG.no_connection);
  });

  it('refuses a live approval while locked and allows it after the five steps and GO LIVE', async () => {
    const mock = useEnnead();
    const live = await firstRun('live');
    const refused = await rejects(api.approveDecision({ decisionId: live.decision_id! }, { live_acknowledged: true } as never));
    expect(refused).toMatchObject({ status: 403, code: 'LIVE_DISABLED' });
    expect((await rejects(api.startRun({ mandateId: (await api.listMandates({ accountId: ids.live })).items[0]!.mandate_id }, { fixture: 'earnings-session' } as never))).code).toBe('LIVE_DISABLED');
    expect((await api.getRun({ runId: live.run_id })).status).toBe('Review ready');

    // steps in any order; unlock needs all four first
    let la = await apiX.putLiveAccessBroker({ broker: 'Alpaca', alias: 'Main live account', ref: 'vault:broker/main' });
    expect(la.steps[0]).toMatchObject({ key: 'broker', done: true, summary: 'Alpaca · Main live account · vault:broker/main' });
    expect((await rejects(apiX.unlockLiveAccess())).status).toBe(409);
    expect((await rejects(apiX.putLiveAccessBroker({ broker: 'Alpaca', alias: 'x', ref: 'plain-secret' }))).status).toBe(422);
    la = await apiX.putLiveAccessLimits({ capital: '2050.00', planned_loss: '25.00', stress_limit: '55.00', daily_loss: '100.00' });
    expect(la.steps[2]).toMatchObject({ done: true, capital: '2050.00', stress_limit: '55.00' });
    expect((await rejects(apiX.putLiveAccessLimits({ capital: '2050.00', planned_loss: '60.00', stress_limit: '55.00', daily_loss: '100.00' }))).status).toBe(422);
    la = await apiX.putLiveAccessAuthority({ authority: 'review', expiry: 'session' });
    expect(la.steps[3]).toMatchObject({ done: true, authority: 'review', expiry_choice: 'session', expires_at: '2026-11-20T21:00:00Z' });
    // the paper proof is server evaluated: no closed paper trade yet
    expect(la.steps[1]).toMatchObject({ done: false, closed_trades: 0, net: '0.00' });
    expect((await rejects(apiX.unlockLiveAccess())).status).toBe(409);

    await closePaperTrade(mock);
    la = await apiX.getLiveAccess();
    expect(la.steps[1]).toMatchObject({ done: true, closed_trades: 1, net: '26.40' });
    expect(la.live_ready).toBe(false);
    expect(la.blocked_reason).toBe(MSG.not_unlocked);

    la = await apiX.unlockLiveAccess();
    expect(la).toMatchObject({ unlocked: true, live_ready: true, blocked_reason: null });
    expect(la.steps[4]).toMatchObject({ done: true });
    const me = await apiX.getMe();
    expect(me.accounts.find((a) => a.environment === 'live')).toMatchObject({ enabled: true, disabled_reason: null });

    // a live approval without the user's acknowledgement of the live terms is a 422; paper never sends the field
    expect(await rejects(api.approveDecision({ decisionId: live.decision_id! }, {} as never))).toMatchObject({ status: 422 });
    const disposition = await api.approveDecision({ decisionId: live.decision_id! }, { live_acknowledged: true } as never);
    expect(disposition).toMatchObject({ disposition: 'approved', run_status: 'Accepted' });
    mock.advance(23, live.run_id);
    const receipt = await api.getRunReceipt({ runId: live.run_id });
    expect(receipt).toMatchObject({ environment: 'live', net_contribution: '26.40', execution_source: 'alpaca_live' });
    // the live book keeps its own numbers: cash 5000.00 + 27.40, paper untouched by it
    expect(await apiX.getAccountSummary(ids.live)).toMatchObject({ cash: '5027.40', closed_trades: 1, net_trade_contribution: '26.40' });
    const activity = await apiX.listActivity();
    // the same row desk-api writes (crates/storage live_access.rs)
    expect(activity.items.filter((a) => a.kind === 'Live').map((a) => a.message)).toContain('Live trading unlocked (GO LIVE)');
    expect(activity.items.some((a) => a.kind === 'Live trace')).toBe(true);
  });

  it('GO LIVE must be typed exactly, and any later change re-locks', async () => {
    const mock = useEnnead();
    await closePaperTrade(mock);
    await completeLiveSteps();
    expect((await rejects(api.unlockLiveAccess({}, { confirm: 'go live' } as never))).status).toBe(422);
    expect((await apiX.unlockLiveAccess()).live_ready).toBe(true);
    const relocked = await apiX.putLiveAccessAuthority({ authority: 'auto', expiry: '7d' });
    expect(relocked).toMatchObject({ unlocked: false, live_ready: false });
    expect(relocked.steps[3]).toMatchObject({ authority: 'auto', expiry_choice: '7d' });
    expect(relocked.steps[3]!.expires_at).toMatch(/^2026-11-27T15:\d\d:00Z$/);
    expect((await api.listMandates({ accountId: ids.live })).items[0]!.authority).toBe('auto_paper');
  });

  it('revoke locks again but leaves positions and the flatten route alone', async () => {
    const mock = useEnnead();
    await closePaperTrade(mock);
    await completeLiveSteps();
    await apiX.unlockLiveAccess();
    const live = await firstRun('live');
    await api.approveDecision({ decisionId: live.decision_id! }, { live_acknowledged: true } as never);
    mock.advance(14, live.run_id);
    const revoked = await apiX.revokeLiveAccess('Stopping for the day');
    expect(revoked).toMatchObject({ unlocked: false, live_ready: false, blocked_reason: MSG.revoked });
    expect(revoked.revoked_at).not.toBeNull();
    // exits still route
    const plan = await apiX.previewFlatten(ids.live);
    expect(plan.lines[0]).toMatchObject({ sell_qty: 40 });
    await api.executeFlatten({ accountId: ids.live }, { plan_digest: plan.plan_digest } as never);
    expect((await api.getRun({ runId: live.run_id })).status).toBe('Closed');
    // new entries do not
    const m = (await api.listMandates({ accountId: ids.live })).items[0]!;
    expect((await rejects(api.startRun({ mandateId: m.mandate_id }, { fixture: 'earnings-session' } as never))).code).toBe('LIVE_DISABLED');
  });

  it('a Robinhood connection never makes live ready; an operator-disabled server refuses everything', async () => {
    const mock = useEnnead();
    await closePaperTrade(mock);
    await apiX.putLiveAccessBroker({ broker: 'Robinhood MCP', alias: 'External agent', ref: 'vault:rh/main' });
    await apiX.putLiveAccessLimits({ capital: '2050.00', planned_loss: '25.00', stress_limit: '55.00', daily_loss: '100.00' });
    await apiX.putLiveAccessAuthority({ authority: 'review', expiry: '30d' });
    // vector unlock cases: Robinhood live is 403 LIVE_DISABLED with the refusal message
    expect(await rejects(apiX.unlockLiveAccess())).toMatchObject({ status: 403, code: 'LIVE_DISABLED', message: MSG.robinhood_live });
    const la = await apiX.getLiveAccess();
    expect(la).toMatchObject({ unlocked: false, live_ready: false, blocked_reason: MSG.robinhood_live });
    const off = useEnnead({ operatorEnabled: false });
    const state = await apiX.getLiveAccess();
    expect(state).toMatchObject({ operator_enabled: false, live_ready: false, blocked_reason: MSG.operator_disabled });
    expect((await rejects(apiX.putLiveAccessBroker({ broker: 'Alpaca', alias: 'a', ref: 'vault:x' }))).code).toBe('LIVE_DISABLED');
    expect(off.world!.operatorEnabled).toBe(false);
  });
});

describe('mock server: safety controls', () => {
  it('guards: protected guards cannot be switched off in the live book', async () => {
    useEnnead();
    const all = { daily_loss: true, stale_data: true, agent_timeout: true, uncovered: true, authority_expiry: true };
    expect(await apiX.getAccountGuards(ids.paper)).toEqual(all);
    const off = { daily_loss: true, stale_data: false, agent_timeout: false, uncovered: false, authority_expiry: false };
    expect(await apiX.putAccountGuards(ids.paper, off)).toEqual(off);
    expect(await apiX.getAccountGuards(ids.live)).toEqual(all);
    for (const key of LIVE_LOCKED_GUARDS) {
      const err = await rejects(apiX.putAccountGuards(ids.live, { ...all, [key]: false }));
      expect(err).toMatchObject({ status: 422, code: 'VALIDATION' });
      expect(err.violations[0]!.field).toBe(key);
    }
    // nothing was written by a refused request
    expect(await apiX.getAccountGuards(ids.live)).toEqual(all);
    const ok = await apiX.putAccountGuards(ids.live, { ...all, daily_loss: false, agent_timeout: false });
    expect(ok).toMatchObject({ daily_loss: false, agent_timeout: false, uncovered: true });
    // the paper book is untouched
    expect(await apiX.getAccountGuards(ids.paper)).toEqual(off);
    expect((await apiX.listActivity()).items.some((a) => a.kind === 'Risk' && a.message.includes('guards'))).toBe(true);
  });

  it('pause, resume and mandates CRUD', async () => {
    const mock = useEnnead();
    // desk-api requires `{reason}`: a bare POST is a 422, as on the real server
    expect((await rejects(api.pauseAccount({ accountId: ids.paper })))).toMatchObject({ status: 422 });
    expect((await rejects(api.pauseAccount({ accountId: ids.paper }, { reason: '' })))).toMatchObject({ status: 422 });
    expect((await apiX.listOrders(ids.paper)).account.paused).toBe(false);
    await api.pauseAccount({ accountId: ids.paper }, { reason: 'test' });
    expect((await apiX.listOrders(ids.paper)).account.paused).toBe(true);
    const run = await firstRun('paper');
    expect(((await snapshotOf(run.run_id)).decision!).gate_message).toBe('Account is paused. New exposure is blocked.');
    expect((await rejects(api.approveDecision({ decisionId: run.decision_id! }, {} as never))).code).toBe('POLICY_REJECTED');
    expect((await rejects(api.resumeAccount({ accountId: ids.paper })))).toMatchObject({ status: 422 });
    await api.resumeAccount({ accountId: ids.paper }, { reason: 'test' });
    expect((await apiX.listOrders(ids.live)).account.paused).toBe(false);

    const m = (await api.listMandates({ accountId: ids.paper })).items[0]!;
    const paused = await api.setMandatePaused({ mandateId: m.mandate_id }, { paused: true } as never);
    expect(paused.paused).toBe(true);
    expect((await api.listMandates({ accountId: ids.paper })).items[0]!.paused).toBe(true);
    await api.setMandatePaused({ mandateId: m.mandate_id }, { paused: false } as never);

    const input = { name: 'Wide net', capital: '3000.00', planned_loss: '30.00', stress_limit: '60.00', daily_loss: '120.00', daily_model_budget: '3.00', strategy: 'Range breakout', authority: 'review' } as const;
    const bad = await rejects(api.createMandate({ accountId: ids.paper }, { ...input, planned_loss: '90.00' } as never));
    expect(bad).toMatchObject({ status: 422, code: 'VALIDATION' });
    const created = await api.createMandate({ accountId: ids.paper }, input as never);
    expect(created).toMatchObject({ name: 'Wide net', status: 'draft', capital: '3000.00', revision: 1 });
    const activated = await api.activateMandate({ mandateId: created.mandate_id }, undefined, { ifMatch: 1 });
    expect(activated).toMatchObject({ status: 'active', active_revision: 1 });
    expect((await rejects(api.patchMandate({ mandateId: created.mandate_id }, { ...input, name: 'x' } as never, { ifMatch: 7 }))).status).toBe(412);
    const patched = await api.patchMandate({ mandateId: created.mandate_id }, { ...input, name: 'Wider net', reason: 'test' } as never, { ifMatch: 1 });
    expect(patched).toMatchObject({ name: 'Wider net', revision: 2, status: 'draft' });
    expect((await api.listMandates({ accountId: ids.paper })).items).toHaveLength(2);
    expect((await api.listMandates({ accountId: ids.live })).items).toHaveLength(1);
    expect(mock.world!.mandates.filter((x) => x.env === 'paper')).toHaveLength(2);
  });
});

describe('mock server: model routing', () => {
  it('lists the catalog and presets, stages and discards', async () => {
    useEnnead();
    const catalog = (await apiX.listModelCatalog()).items;
    expect(catalog).toHaveLength(9);
    expect(catalog.find((c) => c.model === 'openai-reasoning-demo')).toMatchObject({ provider_type: 'openai', tier: 'Deep', depth: 5, speed: 2, cost_per_call: '0.14', cost_level: 5, illustrative: true });
    expect(catalog.find((c) => c.model === 'local-research-demo')).toMatchObject({ tier: 'Local', cost_per_call: '0.00', cost_level: 1 });
    const base = await apiX.getModelRoutingSummary('paper');
    expect(base).toMatchObject({ environment: 'paper', est_cost_per_run: '0.70', providers_in_use: 6, deep_agents: 5, staged: 0 });
    const presets = (await apiX.listModelRoutingPresets()).items;
    expect(presets.map((p) => p.key)).toEqual(['balanced', 'frugal', 'deep']);
    expect(presets[0]!.assignments).toHaveLength(9);
    expect(presets[0]!.assignments[0]).toMatchObject({ role: 'coordinator', provider_type: 'openai', model: 'openai-reasoning-demo' });
    const providers = (await api.listProviders({})).items;
    for (const a of presets.flatMap((p) => p.assignments)) expect(providers.find((p) => p.id === a.provider_id)?.models).toContain(a.model);

    // the default routing is the balanced preset: nothing to stage
    expect(await apiX.stageModelRoutingPreset('balanced')).toMatchObject({ preset: 'balanced', staged: [], skipped: [] });
    const staged = await apiX.stageModelRoutingPreset('frugal');
    expect(staged).toMatchObject({ preset: 'frugal', environment: 'paper', skipped: [] });
    expect(staged.staged).toHaveLength(9);
    const summary = await apiX.getModelRoutingSummary();
    expect(summary).toMatchObject({ staged: 9, est_cost_per_run: '0.16', deep_agents: 0 });
    expect((await rejects(apiX.stageModelRoutingPreset('nope'))).status).toBe(404);
    const discarded = await apiX.discardModelRouting();
    expect(discarded.discarded).toHaveLength(9);
    expect((await api.listModelProfiles({ environment: 'paper' })).items.every((p) => p.draft === null)).toBe(true);
    expect((await apiX.getModelRoutingSummary()).staged).toBe(0);
  });

  it('publish is atomic: one failing draft publishes nothing', async () => {
    useEnnead();
    await apiX.stageModelRoutingPreset('frugal');
    const providers = (await api.listProviders({})).items;
    // make the provider of one staged role unverified: that role fails the check
    const target = (await api.listModelProfiles({ environment: 'paper' })).items.find((p) => p.draft)!;
    const broken = providers.find((p) => p.id === target.draft!.provider)!;
    await api.updateProvider({ providerId: broken.id }, { name: broken.name, type: broken.type, endpoint: broken.endpoint, models: broken.models, credential: 'fixture' } as never);
    const result = await apiX.publishModelRouting('paper');
    expect(result.published).toEqual([]);
    expect(result.failed.length).toBeGreaterThan(0);
    const after = (await api.listModelProfiles({ environment: 'paper' })).items;
    expect(after.every((p) => p.published.rev === 1)).toBe(true);
    expect(after.filter((p) => p.draft)).toHaveLength(9);

    await api.probeProvider({ providerId: broken.id });
    const ok = await apiX.publishModelRouting('paper');
    expect(ok.failed).toEqual([]);
    expect(ok.published).toHaveLength(9);
    expect(ok.published[0]).toMatchObject({ rev: 2 });
    const done = (await api.listModelProfiles({ environment: 'paper' })).items;
    expect(done.every((p) => p.draft === null && p.published.rev === 2)).toBe(true);
    expect((await apiX.getModelRoutingSummary()).staged).toBe(0);
    // a published preset reaches new runs: pins carry the new revision
    const m = (await api.listMandates({ accountId: ids.paper })).items[0]!;
    await api.declineDecision({ decisionId: (await firstRun('paper')).decision_id! });
    const next = await api.startRun({ mandateId: m.mandate_id }, { fixture: 'earnings-session' } as never);
    expect(next.profile_pins.every((p) => p.revision === 2)).toBe(true);
    // nothing staged: publish is a no-op
    expect(await apiX.publishModelRouting()).toMatchObject({ published: [], failed: [] });
  });

  it('profile draft, test and publish still work per role', async () => {
    useEnnead();
    const profile = (await api.listModelProfiles({ environment: 'paper' })).items[0]!;
    const fields = { ...profile.published, model: 'openai-fast-demo' } as never;
    await api.saveProfileDraft({ profileId: profile.profile_id }, fields);
    const tested = await api.testProfileDraft({ profileId: profile.profile_id }, fields);
    expect(tested.passed).toBe(true);
    const published = await api.publishProfile({ profileId: profile.profile_id }, { draft_digest: tested.draft_digest } as never);
    expect(published.published).toMatchObject({ model: 'openai-fast-demo', rev: 2 });
  });
});

describe('mock server: providers and drafts as the real server keeps them', () => {
  it('stores a provider\'s models as a trimmed, de-duplicated list', async () => {
    useEnnead();
    const body = { name: 'Team Groq', type: 'Custom', endpoint: 'https://example.test/v1', method: 'fixture', models: ' a-1, b-2 ,,a-1,c-3 ' } as never;
    const made = await api.createProvider({}, body);
    expect(made.models).toEqual(['a-1', 'b-2', 'c-3']);
    const edited = await api.updateProvider({ providerId: made.id }, { ...(body as object), models: 'x, x' } as never);
    expect(edited.models).toEqual(['x']);
  });

  it('a draft identical to the published profile is dropped, a changed one is kept', async () => {
    useEnnead();
    const profile = (await api.listModelProfiles({ environment: 'paper' })).items[0]!;
    const changed = { ...profile.published, model: 'openai-fast-demo' } as never;
    expect((await api.saveProfileDraft({ profileId: profile.profile_id }, changed)).draft).not.toBeNull();
    const back = await api.saveProfileDraft({ profileId: profile.profile_id }, { ...profile.published } as never);
    expect(back.draft).toBeNull();
    const list = (await api.listModelProfiles({ environment: 'paper' })).items;
    expect(list.find((p) => p.profile_id === profile.profile_id)!.draft).toBeNull();
  });
});

describe('mock server: shell data', () => {
  it('stores theme and watchlist in the preferences and logs workspace changes', async () => {
    useEnnead();
    const prefs = await apiX.getPreferences();
    expect(prefs).toMatchObject({ workspace_name: 'Ennead workspace', theme: 'light', watchlist: [] });
    const dark = await apiX.putPreferences({ ...prefs, theme: 'dark', watchlist: ['KITE'] });
    expect(dark).toMatchObject({ theme: 'dark', watchlist: ['KITE'] });
    expect((await apiX.getPreferences()).theme).toBe('dark');
    const before = (await apiX.listActivity()).total;
    await apiX.putPreferences({ ...dark, theme: 'light' });
    expect((await apiX.listActivity()).total).toBe(before); // theme alone is not a workspace event
    await apiX.putPreferences({ ...dark, workspace_name: 'Trading desk' });
    const page = await apiX.listActivity();
    expect(page.total).toBe(before! + 1);
    expect(page.items[0]).toMatchObject({ kind: 'Workspace', message: 'Workspace preferences updated' });
    expect((await rejects(apiX.putPreferences({ ...dark, workspace_name: '  ' }))).status).toBe(422);
    expect((await apiX.getMe()).workspace_name).toBe('Trading desk');
  });

  it('opportunities, evaluations, strategies, providers, brokers', async () => {
    useEnnead();
    const o = await apiX.getLatestOpportunities(ids.paper);
    expect(o.items.map((c) => [c.sym, c.state, c.score, c.valid_until])).toEqual([
      ['KITE', 'Eligible', '18.00', 'Until 10:15 ET'], ['ORLN', 'Eligible', '6.00', 'Until 10:20 ET'],
      ['VLTA', 'Skipped', '-2.00', 'Next check 10:30 ET'], ['MRDN', 'Skipped', null, 'Next quote'],
    ]);
    expect(o.items[0]!.pairs.map((p) => p.strategy)).toEqual(['Event continuation', 'Range breakout', 'Trend following']);
    expect(o.items[0]!.pairs[1]).toMatchObject({ score: '4.00', note: 'Lower conservative payoff on the same horizon.' });
    const strategies = (await apiX.listStrategyVersions()).items;
    expect(strategies[0]!.known_failure).toBe('Headline later corrected by the issuer');
    const ev = await api.startEvaluation({ strategyVersionId: strategies[0]!.strategy_version_id }, { dataset: 'Earnings session', capital: '2050.00' } as never);
    expect(ev.variants.map((v) => v.net_result)).toEqual(['27.24', '27.08', '26.40']);
    const wide = await api.startEvaluation({ strategyVersionId: strategies[0]!.strategy_version_id }, { dataset: 'Wide-spread session', capital: '2050.00' } as never);
    expect(wide.variants.map((v) => [v.net_result, v.trade_count])).toEqual([['0.00', 0], ['-0.16', 0], ['-0.84', 0]]);
    expect((await api.listEvaluations({})).items).toHaveLength(2);
    const created = await api.createProvider({}, { name: 'Mine', type: 'Custom', endpoint: 'https://example.invalid/v1', models: ['m1'], credential: 'none' } as never);
    expect(created).toMatchObject({ name: 'Mine', verified: false });
    expect((await api.probeProvider({ providerId: created.id })).verified).toBe(true);
    const caps = await api.getModelCapabilities({ providerId: created.id, model: 'm1' });
    expect(caps.reasoning.kind).toBe('none');
    const conns = (await api.listConnections({})).items;
    expect(conns.map((c) => c.name)).toEqual(['Local simulator', 'Alpaca', 'Robinhood MCP']);
    const saved = await api.saveConnectionDraft({ connectionId: conns[1]!.connection_id }, { environment: 'Paper', alias: 'Main', ref: 'vault:broker/x', endpoint: 'https://paper-api.alpaca.markets' } as never);
    expect(saved.status_label).toBe('Draft configured');
    const log = (await apiX.listActivity()).items.map((a) => a.message);
    expect(log).toContain('Completed fixture comparison · Earnings session');
    expect(log).toContain('Alpaca · Setup draft saved');
  });

  it('export of a receipt carries the trace and revisions', async () => {
    const mock = useEnnead();
    const run = await firstRun('paper');
    await api.approveDecision({ decisionId: run.decision_id! }, {} as never);
    mock.advance(23);
    const exp = (await api.exportRunReceipt({ runId: run.run_id })) as any;
    expect(exp).toMatchObject({ mode: 'paper', status: 'Closed', net_contribution: '26.40', strategy: 'Event continuation v5' });
    expect(exp.traces.at(-1)).toMatchObject({ actor: 'Outcome reviewer', event: 'Receipt reconciled' });
    expect(exp.traces.find((t: any) => t.event === 'You approved')).toMatchObject({ actor: 'You', kind: 'Answered' });
    expect(exp.profile_revisions).toHaveLength(9);
  });
});

describe('mock server: real gate option', () => {
  it('refuses a live entry from a fixture-derived run with the contract message, only when asked', async () => {
    const mock = useEnnead({ realGate: true });
    await closePaperTrade(mock);
    await completeLiveSteps();
    await apiX.unlockLiveAccess();
    const live = await firstRun('live');
    expect(await rejects(api.approveDecision({ decisionId: live.decision_id! }, { live_acknowledged: true } as never))).toMatchObject({
      status: 403,
      code: 'LIVE_DISABLED',
      message: MSG.fixture_run,
    });
  });
});

describe('mock server: vector texts', () => {
  it('the mock refusal messages are the vector messages', async () => {
    const { BLOCKED } = await import('../../mocks/world');
    expect(BLOCKED).toEqual(MSG);
  });
});

describe('mock server: connections per book (BookEnvironment)', () => {
  it('the paper book keeps its three tiles; the live book lists only the live account’s own connections', async () => {
    useEnnead();
    const names = async (environment?: 'paper' | 'live') =>
      (await api.listConnections(environment ? { environment } : {})).items.map((c) => [c.broker, c.environment]);
    const paper = [['simulator', 'paper'], ['alpaca', 'paper'], ['robinhood_mcp', 'live']];
    expect(await names()).toEqual(paper);
    expect(await names('paper')).toEqual(paper);
    // before live-access step 1: only the Robinhood MCP preview
    expect(await names('live')).toEqual([['robinhood_mcp', 'live']]);
    await apiX.putLiveAccessBroker({ broker: 'Alpaca', alias: 'Main live account', ref: 'vault:broker/alpaca-live' });
    // step 1 chose Alpaca: the live book lists live Alpaca and the preview; the paper book never shows live Alpaca
    expect(await names('live')).toEqual([['alpaca', 'live'], ['robinhood_mcp', 'live']]);
    expect(await names('paper')).toEqual(paper);
    // the live connection's market universe is readable and writable by its id
    const live = (await api.listConnections({ environment: 'live' })).items[0]!;
    const saved = await api.putMarketUniverse({ connectionId: live.connection_id }, { symbols: ['AAPL'], feed: 'iex' });
    expect(saved.symbols).toEqual(['AAPL']);
  });
});
