// @vitest-environment node
/**
 * The mock server cannot drift from the contract: every operation the app calls is answered by the mock and the
 * response is checked against the generated types (src/api/schema.d.ts, from contracts/openapi/desk-api.v1.yaml): the
 * required keys, no key the contract does not know, enum values, nullability, array and object shapes. Errors are
 * checked against the `Error` body; the status of each answer must be one the operation documents.
 *
 * The runtime checker walks the types with the TypeScript compiler API, so no schema library is needed. The Room's
 * snapshot is also compared with contracts/test-vectors/room.json (the real server's own golden values).
 */
import { writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { describe, expect, it } from 'vitest';
import room from '../../../../../contracts/test-vectors/room.json';
import { operationIds, routes, type OperationId } from '../../api/client';
import { createMock, type Mock } from '../../mocks';

// ---- a runtime checker over the generated types ---------------------------------------------------------------------
const schemaPath = fileURLToPath(new URL('../../api/schema.d.ts', import.meta.url));
const program = ts.createProgram([schemaPath], { strict: true, noEmit: true, skipLibCheck: true, target: ts.ScriptTarget.ES2022, types: [] });
const checker = program.getTypeChecker();
const operationsType = checker.getTypeAtLocation(
  program.getSourceFile(schemaPath)!.statements.find((s) => ts.isInterfaceDeclaration(s) && s.name.text === 'operations')!,
);
const F = ts.TypeFlags;

const componentsType = checker.getTypeAtLocation(
  program.getSourceFile(schemaPath)!.statements.find((s) => ts.isInterfaceDeclaration(s) && s.name.text === 'components')!,
);
/** `components.schemas[name]` */
const schemaType = (name: string): ts.Type => member(member(componentsType, 'schemas')!, name)!;

const member = (t: ts.Type, name: string): ts.Type | undefined => {
  const s = t.getProperty(name);
  return s ? checker.getNonNullableType(checker.getTypeOfSymbol(s)) : undefined;
};

/** status -> the JSON body type the operation documents (undefined when the answer has no body) */
function documented(op: string): Map<number, ts.Type | undefined> {
  const out = new Map<number, ts.Type | undefined>();
  const responses = member(member(operationsType, op)!, 'responses')!;
  for (const p of checker.getPropertiesOfType(responses)) {
    const status = Number(p.name);
    if (!Number.isInteger(status)) continue;
    const content = member(checker.getNonNullableType(checker.getTypeOfSymbol(p)), 'content');
    out.set(status, content && member(content, 'application/json'));
  }
  return out;
}

/** a member declared with the contract's `Decimal` (alone or with null) */
const declaredDecimal = (p: ts.Symbol): boolean => {
  const decl = p.valueDeclaration;
  return !!decl && ts.isPropertySignature(decl) && !!decl.type && /\["Decimal"\]/.test(decl.type.getText());
};

let decimals = 0;
const kind = (v: unknown) => (v === null ? 'null' : Array.isArray(v) ? 'array' : typeof v);

function errorsOf(v: unknown, t: ts.Type, path: string): string[] {
  const f = t.flags;
  if (f & (F.Any | F.Unknown)) return [];
  if (t.isUnion()) {
    const results = t.types.map((m) => errorsOf(v, m, path));
    if (results.some((r) => r.length === 0)) return [];
    // all literals (an enum): say which values are allowed
    if (t.types.every((m) => m.flags & (F.StringLiteral | F.NumberLiteral | F.Null | F.Undefined))) {
      const allowed = t.types.filter((m) => m.flags & (F.StringLiteral | F.NumberLiteral)).map((m) => JSON.stringify((m as ts.StringLiteralType).value));
      return [`${path}: ${JSON.stringify(v)} is not one of ${allowed.join(' | ')}`];
    }
    // report the member that fits the value best (not null or undefined, unless the value is)
    const live = t.types.map((m, i) => ({ m, r: results[i]! })).filter((x) => v === null || v === undefined || !(x.m.flags & (F.Null | F.Undefined | F.Void)));
    return live.sort((a, b) => a.r.length - b.r.length)[0]!.r;
  }
  if (f & F.Null) return v === null ? [] : [`${path}: expected null, got ${kind(v)}`];
  if (f & (F.Undefined | F.Void)) return v === undefined ? [] : [`${path}: expected nothing`];
  if (f & F.StringLiteral) return v === (t as ts.StringLiteralType).value ? [] : [`${path}: expected "${(t as ts.StringLiteralType).value}", got ${JSON.stringify(v)}`];
  if (f & F.NumberLiteral) return v === (t as ts.NumberLiteralType).value ? [] : [`${path}: expected ${(t as ts.NumberLiteralType).value}`];
  if (f & F.BooleanLiteral) return v === ((t as unknown as { intrinsicName: string }).intrinsicName === 'true') ? [] : [`${path}: expected a boolean literal`];
  if (f & (F.String | F.TemplateLiteral)) return typeof v === 'string' ? [] : [`${path}: expected a string, got ${kind(v)}`];
  if (f & F.Number) return typeof v === 'number' ? [] : [`${path}: expected a number, got ${kind(v)}`];
  if (f & F.Boolean) return typeof v === 'boolean' ? [] : [`${path}: expected a boolean, got ${kind(v)}`];
  if (checker.isArrayType(t)) {
    if (!Array.isArray(v)) return [`${path}: expected an array, got ${kind(v)}`];
    const element = checker.getTypeArguments(t as ts.TypeReference)[0]!;
    return v.flatMap((x, i) => errorsOf(x, element, `${path}[${i}]`));
  }
  if (f & (F.Object | F.Intersection)) {
    if (v === null || typeof v !== 'object' || Array.isArray(v)) return [`${path}: expected an object, got ${kind(v)}`];
    const record = v as Record<string, unknown>;
    const errors: string[] = [];
    const props = checker.getPropertiesOfType(t);
    for (const p of props) {
      if (!(p.name in record)) {
        // `$defs` is the JSON schema's own library of definitions, not a member of what the server sends
        if (!(p.flags & ts.SymbolFlags.Optional) && p.name !== '$defs') errors.push(`${path}.${p.name}: missing`);
        continue;
      }
      errors.push(...errorsOf(record[p.name], checker.getTypeOfSymbol(p), `${path}.${p.name}`));
      // a Decimal is a plain decimal string: no exponent, no float, at most 8 fractional digits
      const value = record[p.name];
      if (typeof value === 'string' && declaredDecimal(p)) decimals++;
      if (typeof value === 'string' && declaredDecimal(p) && !/^-?\d+(\.\d{1,8})?$/.test(value)) errors.push(`${path}.${p.name}: "${value}" is not a Decimal`);
    }
    const index = checker.getIndexInfosOfType(t).find((i) => i.keyType.flags & F.String);
    const known = new Set(props.map((p) => p.name));
    for (const k of Object.keys(record)) {
      if (known.has(k) || k === '$defs') continue;
      // an event's payload is typed per event type: its members beyond the common ones are open
      if (index) errors.push(...(index.type.flags & F.Never ? [] : errorsOf(record[k], index.type, `${path}.${k}`)));
      else if (!path.endsWith('.payload')) errors.push(`${path}.${k}: not in the contract`);
    }
    return errors;
  }
  return [`${path}: unsupported type`];
}

// ---- driving the mock ---------------------------------------------------------------------------------------------
type Call = { op: OperationId; path?: Record<string, string>; query?: Record<string, string>; body?: unknown; headers?: Record<string, string>; status?: number };

/** the statuses the mock answers that the operation's `responses` do not list (each a CONTRACT ISSUE, see the report) */
const UNDOCUMENTED = new Set<string>([
  // approveDecision's description says 403 LIVE_DISABLED for a live account whose access is not ready; `responses` lists 409, 410, 422 only
  'approveDecision 403',
]);

async function send(mock: Mock, c: Call) {
  const [method, template] = routes[c.op];
  const url = template.replace(/\{(\w+)\}/g, (_, k: string) => encodeURIComponent(c.path?.[k] ?? 'missing-' + k));
  const query = c.query ? '?' + new URLSearchParams(c.query).toString() : '';
  const res = await mock.fetch(url + query, {
    method,
    headers: { 'content-type': 'application/json', 'idempotency-key': 'k-' + Math.random().toString(36).slice(2), ...c.headers },
    body: c.body === undefined ? undefined : JSON.stringify(c.body),
  });
  const text = await res.text();
  return { status: res.status, body: text ? JSON.parse(text) : undefined };
}

const problems: string[] = [];
const seen = new Set<string>();
async function check(mock: Mock, c: Call) {
  if (!mock.handles(c.op)) return undefined;
  const { status, body } = await send(mock, c);
  const label = `${c.op} ${status}`;
  seen.add(c.op);
  if (c.status !== undefined) expect(status, label).toBe(c.status);
  const types = documented(c.op);
  const bodyType = types.has(status) ? types.get(status) : status >= 400 ? errorBody : undefined;
  if (!types.has(status) && !UNDOCUMENTED.has(label)) problems.push(`${label}: status not documented by the operation`);
  if (bodyType) problems.push(...errorsOf(body, bodyType, label));
  else if (types.has(status) && body !== undefined && status < 400) problems.push(`${label}: the contract documents no body`);
  return body;
}
// the shared Error body of components.responses.Error (every operation that documents an error points at it)
const errorBody = documented('approveDecision').get(409)!;

/** the distinct problems, array positions folded */
const summary = () => {
  const lines = [...new Set(problems.map((p) => p.replace(/\[\d+\]/g, '[]')))];
  // DRIFT_OUT=<file> writes the list for a closer look
  if (process.env.DRIFT_OUT) writeFileSync(process.env.DRIFT_OUT, lines.join('\n'));
  return lines;
};

const A = { paper: '00000000-0000-4000-8000-000000000002', live: '00000000-0000-4000-8000-000000000004' };

/** every operation, in an order that makes the later calls valid */
async function scenario(mock: Mock) {
  const get = (op: OperationId, path: Call['path'] = {}, query?: Call['query']) => check(mock, { op, path, query });
  const post = (op: OperationId, path: Call['path'], body?: unknown, extra: Partial<Call> = {}) => check(mock, { op, path, body, ...extra });
  const accountId = A.paper;
  const a = { accountId };

  await get('getHealth');
  await get('getMe');
  const prefs = await get('getPreferences');
  await post('putPreferences', {}, prefs);
  await get('listActivity', {}, { limit: '5' });
  await get('exportActivity');
  await get('getAccountSummary', a);
  await get('getEquityHistory', a, { range: '1M', anchor: '2' });
  const mandates = (await get('listMandates', a)) as { items: { mandate_id: string; revision: number }[] };
  const m = mandates.items[0]!;
  await get('getMandate', { mandateId: m.mandate_id });
  const input = { ...(m as object) } as Record<string, unknown>;
  await post('patchMandate', { mandateId: m.mandate_id }, { ...input, reason: 'drift test' }, { headers: { 'if-match': `"${m.revision}"` } });
  const runs = (await get('listRuns', a)) as { items: { run_id: string; decision_id: string | null; status: string }[] };
  const run = runs.items.at(-1)!;
  await get('getLatestOpportunities', a);
  // real desk 6.1, 7.1
  await get('getDeskStatus', a);
  await post('putMandateDiscovery', { mandateId: m.mandate_id }, { follow_discovery: true });
  await get('getRun', { runId: run.run_id });
  await get('getRunSnapshot', { runId: run.run_id }, { environment: 'paper' });
  await get('streamRunEvents', { runId: run.run_id }, { after: '0' });
  await get('getRunOpportunities', { runId: run.run_id });
  await post('controlRunClock', { runId: run.run_id }, { action: 'pause' });
  await get('getDecision', { decisionId: run.decision_id! });
  await get('getPlanOptions', { decisionId: run.decision_id! });
  await get('getRunEvidence', { runId: run.run_id }, { environment: 'paper' });
  await get('listRunQuestions', { runId: run.run_id });
  await post('answerRunQuestion', { runId: run.run_id, questionId: 'q-0000000000000000' }, { answer: 'yes' });
  await get('getAttention', a);
  await get('listOrders', a);
  await get('listReceipts', a);
  await get('getPerformance', a);
  await post('previewFlatten', a, {});
  await get('listStrategyVersions');
  const strategies = (await get('listStrategyVersions')) as { items: { strategy_version_id: string }[] };
  await get('getStrategyVersion', { strategyVersionId: strategies.items[0]!.strategy_version_id });
  await get('listEvaluations');
  await post('startEvaluation', { strategyVersionId: strategies.items[0]!.strategy_version_id }, { dataset: 'Earnings session', capital: '2050.00' });
  const evals = (await get('listEvaluations')) as { items: { evaluation_id: string }[] };
  if (evals.items[0]) await get('getEvaluation', { evaluationId: evals.items[0].evaluation_id });
  const providers = (await get('listProviders')) as { items: { id: string; models: string[] }[] };
  const provider = providers.items[0]!;
  await post('createProvider', {}, { name: 'Mine', type: 'Custom', endpoint: 'https://example.invalid/v1', models: ['m1'], credential: 'none' });
  await post('updateProvider', { providerId: provider.id }, { ...provider, name: 'Renamed' });
  await post('probeProvider', { providerId: provider.id }, {});
  await get('getModelCapabilities', { providerId: provider.id, model: provider.models[0]! });
  await post('disableProvider', { providerId: provider.id }, { reason: 'maintenance window' });
  await post('enableProvider', { providerId: provider.id }, {});
  const profiles = (await get('listModelProfiles')) as { items: { profile_id: string; published: Record<string, unknown> }[] };
  const profile = profiles.items[0]!;
  const fields = { ...profile.published, prompt: 'A different prompt for the drift test.' };
  await post('saveProfileDraft', { profileId: profile.profile_id }, fields);
  const tested = (await post('testProfileDraft', { profileId: profile.profile_id }, fields)) as { draft_digest: string } | undefined;
  const checkId = 'missing';
  await post('publishProfile', { profileId: profile.profile_id }, { draft_digest: tested?.draft_digest });
  await post('saveProfileDraft', { profileId: profile.profile_id }, { ...profile.published, prompt: 'Another prompt.' });
  await post('discardProfileDraft', { profileId: profile.profile_id });
  await post('revokeModelProfile', { profileId: profiles.items[1]!.profile_id }, { reason: 'unsafe output' });
  const connections = (await get('listConnections')) as { items: { connection_id: string }[] };
  const connection = connections.items[0]!;
  await post('saveConnectionDraft', { connectionId: connection.connection_id }, { environment: 'Paper', alias: 'Main', ref: 'vault:broker/x', endpoint: 'https://paper-api.alpaca.markets' });
  await get('getConnectionCapabilities', { connectionId: connection.connection_id });
  await post('testConnection', { connectionId: connection.connection_id }, {});
  await get('getMarketUniverse', { connectionId: connection.connection_id });
  await post('putMarketUniverse', { connectionId: connection.connection_id }, { symbols: ['KITE'] });
  await get('getMarketFeed', { connectionId: connection.connection_id });
  await get('getDiscovery', { connectionId: connection.connection_id });
  await post('putDiscovery', { connectionId: connection.connection_id }, { enabled: true, min_price: '5.00', min_dollar_volume: '2000000.00', max_spread_bp: '10', max_watch: 20, max_new_per_day: 5, use_screener: true, pins: ['AAPL'], excludes: [] });
  await post('putDiscovery', { connectionId: connection.connection_id }, { max_watch: 0, pins: [], excludes: [] });
  // round 1: strategy-version approval for live entries
  {
    const list = (await get('listStrategyApprovals')) as { items: { strategy_version_id: string; content_digest: string }[] };
    const v = list.items[0]!;
    const path = { strategyVersionId: v.strategy_version_id };
    await post('approveStrategyVersion', path, { confirm: 'APPROVE ' + v.strategy_version_id, content_digest: v.content_digest, note: 'drift test' });
    await post('withdrawStrategyVersion', path, { reason: 'drift test' });
  }
  // market calibration (P0 stub handlers: an empty list, every id unknown; package F replaces them)
  {
    const none = '00000000-0000-4000-8000-000000000001';
    await get('listCalibrations', {}, { symbol: 'AAPL' });
    await get('getCalibration', { calibrationId: none }, undefined);
    await post('approveCalibration', { calibrationId: none }, { confirm: 'APPROVE CALIBRATION cal-00000000', digest: 'sha256:' + '0'.repeat(64) }, { status: 404 });
    await post('revokeCalibration', { calibrationId: none }, {}, { status: 404 });
  }
  // round 1: a Market run (the paper book's own Alpaca connection), its snapshot, and the requote of an expired decision
  {
    const w = mock.world!;
    const alpaca = w.bookConnection('paper')!;
    await post('putMarketUniverse', { connectionId: alpaca.connection_id }, { symbols: ['KITE'], feed: 'iex' });
    const m = w.mandates.find((x) => x.env === 'paper')!;
    const r = w.newRun(m, '', { symbol: 'KITE' });
    w.advance(r, 10);
    await get('getRunSnapshot', { runId: r.uuid }, { environment: 'paper' });
    r.expiresWall = Date.now() - 1;
    await post('requoteMarketRun', { runId: r.uuid });
  }
  await post('activateConnection', { connectionId: connection.connection_id }, {});
  await get('getHealthReport');
  await post('reconcileAccount', a, {});
  await post('setAccountEgress', a, { enable: true, disposition: 'checked after restore' });
  await get('listAccountBreaks', a, { status: 'all' });
  await get('listSelectionFunnel', a);
  await get('listMissedOpportunities', a);
  await get('getOutcomes', a);
  const episode = { episodeId: '00000000-0000-4000-8000-0000000000e1' };
  await get('listOperatorCommands', episode);
  await post('submitOperatorCommand', episode, { action: 'CloseAll' }, { headers: { 'idempotency-key': 'drift-1' }, status: 404 });
  await post('setBreakDisposition', { accountId, breakId: 'b1' }, { disposition: 'acknowledged', reason: 'seen by operator' });
  await get('getModelCheck', { checkId });
  await post('pauseAccount', a, { reason: 'drift test' });
  await post('resumeAccount', a, { reason: 'drift test' });
  await post('setMandatePaused', { mandateId: m.mandate_id }, { paused: false });
  await post('setMandateExploration', { mandateId: m.mandate_id }, { enabled: true, confirmation: 'EXPLORE PAPER' });
  await post('setMandateExploration', { mandateId: m.mandate_id }, { enabled: false });
  await post('resetLossLimits', { mandateId: m.mandate_id }, { breakers: ['daily_loss'] });
  {
    await get('getAccountGuards', a);
    await check(mock, { op: 'putAccountGuards', path: a, body: { daily_loss: true, stale_data: true, agent_timeout: true, uncovered: true, authority_expiry: true } });
    await get('listModelCatalog');
    await get('getModelRoutingSummary');
    const presets = (await get('listModelRoutingPresets')) as { items: { key: string }[] };
    await post('stageModelRoutingPreset', { presetKey: presets.items[0]!.key }, {});
    await post('publishModelRouting', {}, {});
    await post('discardModelRouting', {}, {});
    await get('getLiveAccess');
    await check(mock, { op: 'putLiveAccessBroker', body: { broker: 'Alpaca', alias: 'Main live account', ref: 'vault:broker/main' } });
    await check(mock, { op: 'putLiveAccessLimits', body: { capital: '2050.00', planned_loss: '25.00', stress_limit: '55.00', daily_loss: '100.00' } });
    await check(mock, { op: 'putLiveAccessAuthority', body: { authority: 'review', expiry: 'session' } });
    await check(mock, { op: 'unlockLiveAccess', body: { confirmation: 'GO LIVE' } });
    await post('revokeLiveAccess', {}, {});
  }
  // the proposal: approve it, drive the run, read the receipt, the trade, a cancel and a flatten
  const requoted = (await post('requoteDecision', { decisionId: run.decision_id! })) as { decision_id: string } | undefined;
  const decision = (await get('getDecision', { decisionId: requoted?.decision_id ?? run.decision_id! })) as { decision_id: string; proposal_digest: string; expires_at: string; proposal: { account_id: string; environment: string } };
  await post('approveDecision', { decisionId: decision.decision_id }, { proposal_digest: decision.proposal_digest, account_id: decision.proposal.account_id, environment: decision.proposal.environment, expires_at: decision.expires_at });
  for (let i = 0; i < 12; i++) await post('controlRunClock', { runId: run.run_id }, { action: 'advance' }, {});
  const orders = (await get('listOrders', a)) as { items: { intent_id: string }[] };
  await get('getRunSnapshot', { runId: run.run_id }, { environment: 'paper' });
  await get('getRunReceipt', { runId: run.run_id });
  await get('exportRunReceipt', { runId: run.run_id });
  await get('getTradeReceipt', { tradeId: run.run_id });
  if (orders.items[0]) await post('cancelOrder', { intentId: orders.items[0].intent_id }, {});
  const flat = (await post('previewFlatten', a, {})) as { plan_digest: string } | undefined;
  await post('executeFlatten', a, { plan_digest: flat?.plan_digest ?? 'x', reason: 'drift test' }, {});
  await post('cancelWorkingOrders', a, {});
  // a mandate: refused (422 with the violated field), created, activated; a stale If-Match is 412
  const fresh = { name: 'Wide net', capital: '3000.00', planned_loss: '30.00', stress_limit: '60.00', daily_loss: '120.00', daily_model_budget: '3.00', strategy: 'Range breakout', authority: 'review' };
  await post('createMandate', a, { ...fresh, planned_loss: '90.00' }, { status: 422 });
  const created = (await post('createMandate', a, fresh, { status: 201 })) as { mandate_id: string } | undefined;
  await post('activateMandate', { mandateId: created?.mandate_id ?? 'x' }, undefined, { headers: { 'if-match': '"1"' } });
  await post('patchMandate', { mandateId: m.mandate_id }, fresh, { headers: { 'if-match': '"99"' }, status: 412 });
  // a new run to its proposal, then declined
  const started = (await post('startRun', { mandateId: m.mandate_id }, { fixture: 'earnings-session' })) as { run_id: string } | undefined;
  if (started) {
    for (let i = 0; i < 12; i++) await post('controlRunClock', { runId: started.run_id }, { action: 'advance' });
    const next = (await get('getRun', { runId: started.run_id })) as { decision_id: string | null };
    if (next.decision_id) await post('declineDecision', { decisionId: next.decision_id }, {});
    await get('getRunSnapshot', { runId: started.run_id }, { environment: 'paper' });
  }
  // errors: an unknown run, an approval that is no longer pending, a live approval and a live run while locked
  await get('getRun', { runId: '00000000-0000-4000-8000-0000000fffff' });
  {
    const liveRun = ((await get('listRuns', { accountId: A.live })) as { items: { decision_id: string }[] }).items[0]!;
    await post('approveDecision', { decisionId: liveRun.decision_id }, { account_id: A.live, environment: 'live', proposal_digest: 'sha256:' + '0'.repeat(64), expires_at: '2026-11-20T15:15:00Z' });
    await post('startRun', { mandateId: '00000000-0000-4000-8000-000000000011' }, { fixture: 'earnings-session' });
  }
  await post('completeSetup', {}, { token: 'drift' });
  await post('logout', {});
}

describe('the mock server answers the contract', () => {
  it('every operation of the ennead engine, success and error bodies alike', async () => {
    const mock = createMock({ engine: 'ennead' });
    await scenario(mock);
    mock.dispose();
    expect(summary()).toEqual([]);
    // the Decimal members were really checked
    expect(decimals).toBeGreaterThan(100);
    // the scenario reached every operation the contract has
    expect(operationIds.filter((op) => !seen.has(op))).toEqual([]);
  });

  it('the Room projection has the members and value shapes of the server vector (room.json)', async () => {
    // the @3 snapshots: pin the earnings-session fixture (the mock defaults to earnings-session-t2)
    const mock = createMock({ engine: 'ennead', fixture: 'earnings-session' });
    const res = await mock.fetch(`/v1/runs/${mock.seedRunId}/snapshot?environment=paper`);
    mock.advance(10);
    const at10 = (await res.json()) as Record<string, any>;
    const vector = (room.snapshots as Record<string, any>[]).find((x) => x.bar === 10)!;
    const keys = (o: object) => Object.keys(o).sort();
    // every member the vector asserts is sent; what the vector does not list is a member the server also sends
    expect(keys(at10.dissents[0])).toEqual([...keys(vector.dissents[0]), 'topic'].sort());
    expect(keys(at10.plan.levels[0])).toEqual([...keys(vector.plan_levels[0]), 'from_bar'].sort());
    expect(keys(at10.phases[0])).toEqual(keys({ ...vector.phases[0], started: true }));
    expect(keys(at10.lanes[0])).toEqual(keys(vector.lanes_partial[0]));
    expect(keys(at10.quote)).toEqual(keys(vector.quote));
    expect(at10.votes.map((v: { stance: string }) => v.stance)).toEqual(vector.votes.map((v: { stance: string }) => v.stance));
    // the Target 2 world adds the chosen/runner_up candidate cards to the vector's rationale and runner_up_note
    expect(keys(at10.proposal_extras)).toEqual([...keys(vector.proposal_extras), 'chosen', 'runner_up'].sort());
    expect(at10.pnl_by_bar).toHaveLength(vector.pnl_by_bar.length);
    expect(at10.spend_by_bar).toHaveLength(vector.spend_by_bar.length);
    expect(at10.plan_by_bar).toHaveLength(24);
    expect(at10.plan_by_bar.slice(0, 10).every((p: unknown) => p === null)).toBe(true);
    expect(at10.plan_by_bar[10]).not.toBeNull();
    // the planned phases still ahead carry bars once the proposal exists, and the decision's proposal is digest-bound: no strategy text inside it
    expect(at10.phases.filter((p: { started: boolean }) => !p.started).every((p: { start_bar: unknown }) => typeof p.start_bar === 'number')).toBe(true);
    expect(at10.decision.proposal).not.toHaveProperty('rationale');
    expect(at10.decision.proposal.runner_up).not.toHaveProperty('note');
    // money is a 2 dp string
    const money = /^-?\d+\.\d{2}$/;
    for (const v of [at10.quote.last, at10.quote.change, ...at10.plan.levels.flatMap((l: { price: string; pnl: string | null }) => [l.price, l.pnl].filter(Boolean))]) expect(v).toMatch(money);
    mock.dispose();
  });

  it('the Room projection of the earnings-session-t2 world carries the target2_cases levels (room.json)', async () => {
    const mock = createMock({ engine: 'ennead' });
    const res = await mock.fetch(`/v1/runs/${mock.seedRunId}/snapshot?environment=paper`);
    mock.advance(10);
    const at10 = (await res.json()) as Record<string, any>;
    const t2 = (room as any).target2_cases;
    const vector = t2.snapshots.find((x: { bar: number }) => x.bar === 10);
    const keys = (o: object) => Object.keys(o).sort();
    const target2 = at10.plan.levels.find((l: { kind: string }) => l.kind === 'target2');
    const vt2 = vector.plan_levels.find((l: { kind: string }) => l.kind === 'target2');
    expect(target2).toBeDefined();
    expect(keys(target2)).toEqual(keys(vt2));
    expect(target2).toMatchObject({ price: vt2.price, qty: vt2.qty, hit_bar: null });
    expect(at10.plan.levels.map((l: { kind: string }) => l.kind)).toEqual(vector.plan_levels.map((l: { kind: string }) => l.kind));
    mock.dispose();
  });

  it('the event stream sends the frames of asyncapi/events.v1.yaml: trace (an envelope), clock (RunClock), run (Run)', async () => {
    const mock = createMock({ engine: 'ennead' });
    const frames: { name: string; data: unknown }[] = [];
    const source = new (mock.EventSource as unknown as new (url: string) => EventTarget & { close(): void })(`/v1/runs/${mock.seedRunId}/events?environment=paper&after=0`);
    for (const name of ['trace', 'clock', 'run'])
      source.addEventListener(name, (e) => frames.push({ name, data: JSON.parse((e as MessageEvent).data) }));
    await new Promise((done) => setTimeout(done, 5));
    mock.approveSeed();
    mock.advance(14);
    source.close();
    mock.dispose();
    const types: Record<string, ts.Type> = { trace: schemaType('event-envelope.v1'), clock: schemaType('RunClock'), run: schemaType('Run') };
    const problems = frames.flatMap((f) => errorsOf(f.data, types[f.name]!, f.name));
    expect(problems).toEqual([]);
    expect(new Set(frames.map((f) => f.name))).toEqual(new Set(['trace', 'clock', 'run']));
    // the tape rows on the stream have the real types
    const seen = frames.filter((f) => f.name === 'trace').map((f) => (f.data as { type: string }).type);
    expect(seen).toEqual(expect.arrayContaining(['stress.tested', 'proposal.created', 'approval.requested', 'approval.granted', 'order.acknowledged', 'fill.booked']));
  });

  // The Vector-era engine (`engine: 'legacy'`) is not checked: three shell tests use it, and its seed is the contract example
  // (contracts/examples/fresh-install.json), which is abbreviated (mandate policy with 4 of 24 members, profile_pins as a
  // placeholder, decision.proposal as a string). See the CONTRACT ISSUE lines of the report.
});
