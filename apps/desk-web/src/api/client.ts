/** Owner: F1. Typed client: `api.<operationId>(params, body?, opts?)`. Signatures from W0. */
import { copy } from '../copy';
import { nonce } from '../ui/format';
import type { components, operations } from './schema';
import type { Environment } from './types';

export type Schemas = components['schemas'];
export type OperationId = keyof operations;

type Defined<T> = [NonNullable<T>] extends [never] ? object : NonNullable<T>;
type PathParams<K extends OperationId> = operations[K]['parameters'] extends { path?: infer P } ? Defined<P> : object;
type QueryParams<K extends OperationId> = operations[K]['parameters'] extends { query?: infer Q } ? Defined<Q> : object;

/** Path and query parameters, merged. Headers travel in `opts`. */
export type Params<K extends OperationId> = PathParams<K> & QueryParams<K>;

export type Body<K extends OperationId> = operations[K] extends {
  requestBody?: { content: { 'application/json': infer B } };
}
  ? B
  : never;

type Json<R> = R extends { content: { 'application/json': infer T } } ? T : never;
type Success<R> = R extends { 200: infer A }
  ? Json<A>
  : R extends { 201: infer A }
    ? Json<A>
    : R extends { 202: infer A }
      ? Json<A>
      : void;

export type Result<K extends OperationId> = Success<operations[K]['responses']>;

export interface RequestOptions {
  idempotencyKey?: string;
  ifMatch?: number | string;
  signal?: AbortSignal;
}

export type Api = {
  [K in OperationId]: (params: Params<K>, body?: Body<K>, opts?: RequestOptions) => Promise<Result<K>>;
};

export class ApiError extends Error {
  status: number;
  code: string;
  violations: { field: string; message: string }[];
  current: unknown;
  /** the server's `retry_class` ("safe": the same request may be sent again) */
  retryClass: string | undefined;
  /** a 429's Retry-After, in milliseconds */
  retryAfterMs: number | undefined;

  constructor(
    status: number,
    code: string,
    message: string,
    violations: { field: string; message: string }[] = [],
    current?: unknown,
    retryClass?: string,
    retryAfterMs?: number,
  ) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
    this.violations = violations;
    this.current = current;
    this.retryClass = retryClass;
    this.retryAfterMs = retryAfterMs;
  }
}

type Method = 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';
/** [method, path, accepts Idempotency-Key] */
export const routes: Record<OperationId, readonly [Method, string, true?]> = {
  getHealth: ['GET', '/v1/health'],
  completeSetup: ['POST', '/v1/auth/setup'],
  logout: ['POST', '/v1/auth/logout'],
  getMe: ['GET', '/v1/me'],
  getPreferences: ['GET', '/v1/workspace/preferences'],
  putPreferences: ['PUT', '/v1/workspace/preferences'],
  listActivity: ['GET', '/v1/activity'],
  exportActivity: ['GET', '/v1/activity/export'],
  getAccountSummary: ['GET', '/v1/accounts/{accountId}/summary'],
  getEquityHistory: ['GET', '/v1/accounts/{accountId}/equity-history'],
  listMandates: ['GET', '/v1/accounts/{accountId}/mandates'],
  createMandate: ['POST', '/v1/accounts/{accountId}/mandates', true],
  getMandate: ['GET', '/v1/mandates/{mandateId}'],
  patchMandate: ['PATCH', '/v1/mandates/{mandateId}'],
  activateMandate: ['POST', '/v1/mandates/{mandateId}/activate', true],
  setMandatePaused: ['POST', '/v1/mandates/{mandateId}/pause'],
  setMandateExploration: ['POST', '/v1/mandates/{mandateId}/exploration'],
  resetLossLimits: ['POST', '/v1/mandates/{mandateId}/reset-loss-limits', true],
  startRun: ['POST', '/v1/mandates/{mandateId}/runs', true],
  listRuns: ['GET', '/v1/accounts/{accountId}/runs'],
  getLatestOpportunities: ['GET', '/v1/accounts/{accountId}/opportunities/latest'],
  getRun: ['GET', '/v1/runs/{runId}'],
  getRunSnapshot: ['GET', '/v1/runs/{runId}/snapshot'],
  streamRunEvents: ['GET', '/v1/runs/{runId}/events'],
  getRunOpportunities: ['GET', '/v1/runs/{runId}/opportunities'],
  controlRunClock: ['POST', '/v1/runs/{runId}/clock'],
  getRunReceipt: ['GET', '/v1/runs/{runId}/receipt'],
  exportRunReceipt: ['GET', '/v1/runs/{runId}/receipt/export'],
  getDecision: ['GET', '/v1/decisions/{decisionId}'],
  approveDecision: ['POST', '/v1/decisions/{decisionId}/approve', true],
  declineDecision: ['POST', '/v1/decisions/{decisionId}/decline', true],
  requoteDecision: ['POST', '/v1/decisions/{decisionId}/requote', true],
  pauseAccount: ['POST', '/v1/accounts/{accountId}/pause', true],
  resumeAccount: ['POST', '/v1/accounts/{accountId}/resume', true],
  listOrders: ['GET', '/v1/accounts/{accountId}/orders'],
  cancelOrder: ['POST', '/v1/orders/{intentId}/cancel', true],
  previewFlatten: ['POST', '/v1/accounts/{accountId}/flatten/preview'],
  executeFlatten: ['POST', '/v1/accounts/{accountId}/flatten', true],
  listReceipts: ['GET', '/v1/accounts/{accountId}/receipts'],
  getTradeReceipt: ['GET', '/v1/trades/{tradeId}/receipt'],
  getPerformance: ['GET', '/v1/accounts/{accountId}/performance'],
  listStrategyVersions: ['GET', '/v1/strategy-versions'],
  getStrategyVersion: ['GET', '/v1/strategy-versions/{strategyVersionId}'],
  startEvaluation: ['POST', '/v1/strategy-versions/{strategyVersionId}/evaluations', true],
  listEvaluations: ['GET', '/v1/evaluations'],
  getEvaluation: ['GET', '/v1/evaluations/{evaluationId}'],
  listProviders: ['GET', '/v1/providers'],
  createProvider: ['POST', '/v1/providers'],
  updateProvider: ['PUT', '/v1/providers/{providerId}'],
  probeProvider: ['POST', '/v1/providers/{providerId}/probe'],
  getModelCapabilities: ['GET', '/v1/providers/{providerId}/models/{model}/capabilities'],
  listModelProfiles: ['GET', '/v1/model-profiles'],
  saveProfileDraft: ['PUT', '/v1/model-profiles/{profileId}/draft'],
  discardProfileDraft: ['DELETE', '/v1/model-profiles/{profileId}/draft'],
  testProfileDraft: ['POST', '/v1/model-profiles/{profileId}/test'],
  publishProfile: ['POST', '/v1/model-profiles/{profileId}/publish'],
  listConnections: ['GET', '/v1/connections'],
  saveConnectionDraft: ['PUT', '/v1/connections/{connectionId}'],
  getConnectionCapabilities: ['GET', '/v1/connections/{connectionId}/capabilities'],
  testConnection: ['POST', '/v1/connections/{connectionId}/test'],
  getMarketUniverse: ['GET', '/v1/connections/{connectionId}/market-universe'],
  // real desk (design 6.1, 7.1)
  getDiscovery: ['GET', '/v1/connections/{connectionId}/discovery'],
  putDiscovery: ['PUT', '/v1/connections/{connectionId}/discovery'],
  putMandateDiscovery: ['PUT', '/v1/mandates/{mandateId}/discovery'],
  getDeskStatus: ['GET', '/v1/accounts/{accountId}/desk-status'],
  putMarketUniverse: ['PUT', '/v1/connections/{connectionId}/market-universe'],
  getMarketFeed: ['GET', '/v1/connections/{connectionId}/market-feed'],
  activateConnection: ['POST', '/v1/connections/{connectionId}/activate', true],
  getHealthReport: ['GET', '/v1/admin/health-report'],
  reconcileAccount: ['POST', '/v1/admin/accounts/{accountId}/reconcile'],
  setAccountEgress: ['POST', '/v1/admin/accounts/{accountId}/egress'],
  disableProvider: ['POST', '/v1/providers/{providerId}/disable'],
  enableProvider: ['POST', '/v1/providers/{providerId}/enable'],
  getModelCheck: ['GET', '/v1/model-checks/{checkId}'],
  revokeModelProfile: ['POST', '/v1/model-profiles/{profileId}/revoke'],
  listAccountBreaks: ['GET', '/v1/accounts/{accountId}/breaks'],
  setBreakDisposition: ['POST', '/v1/accounts/{accountId}/breaks/{breakId}/disposition', true],
  // Ennead: both books, live access, safety controls, model routing
  cancelWorkingOrders: ['POST', '/v1/accounts/{accountId}/orders/cancel-working', true],
  getAccountGuards: ['GET', '/v1/accounts/{accountId}/guards'],
  putAccountGuards: ['PUT', '/v1/accounts/{accountId}/guards'],
  listModelCatalog: ['GET', '/v1/model-catalog'],
  getModelRoutingSummary: ['GET', '/v1/model-routing/summary'],
  listModelRoutingPresets: ['GET', '/v1/model-routing/presets'],
  stageModelRoutingPreset: ['POST', '/v1/model-routing/presets/{presetKey}/stage'],
  discardModelRouting: ['POST', '/v1/model-routing/discard'],
  publishModelRouting: ['POST', '/v1/model-routing/publish'],
  getLiveAccess: ['GET', '/v1/live-access'],
  putLiveAccessBroker: ['PUT', '/v1/live-access/broker'],
  putLiveAccessLimits: ['PUT', '/v1/live-access/limits'],
  putLiveAccessAuthority: ['PUT', '/v1/live-access/authority'],
  unlockLiveAccess: ['POST', '/v1/live-access/unlock', true],
  revokeLiveAccess: ['POST', '/v1/live-access/revoke'],
  // round 1: Market requote and strategy-version approval for live entries
  requoteMarketRun: ['POST', '/v1/runs/{runId}/requote', true],
  listStrategyApprovals: ['GET', '/v1/strategy-approvals'],
  approveStrategyVersion: ['POST', '/v1/strategy-versions/{strategyVersionId}/approve', true],
  withdrawStrategyVersion: ['POST', '/v1/strategy-versions/{strategyVersionId}/withdraw', true],
  // market calibration (P0 registration; the Calibrations section of the Strategy library uses them)
  listCalibrations: ['GET', '/v1/calibrations'],
  getCalibration: ['GET', '/v1/calibrations/{calibrationId}'],
  approveCalibration: ['POST', '/v1/calibrations/{calibrationId}/approve', true],
  revokeCalibration: ['POST', '/v1/calibrations/{calibrationId}/revoke', true],
  // v2 reads (contract): what needs the person, a run's evidence, a decision's plan options
  getAttention: ['GET', '/v1/accounts/{accountId}/attention'],
  getRunEvidence: ['GET', '/v1/runs/{runId}/evidence'],
  listRunQuestions: ['GET', '/v1/runs/{runId}/questions'],
  answerRunQuestion: ['POST', '/v1/runs/{runId}/questions/{questionId}/answer'],
  getPlanOptions: ['GET', '/v1/decisions/{decisionId}/plan-options'],
  listSelectionFunnel: ['GET', '/v1/accounts/{accountId}/selection-funnel'],
  getOutcomes: ['GET', '/v1/accounts/{accountId}/outcomes'],
  listMissedOpportunities: ['GET', '/v1/accounts/{accountId}/missed-opportunities'],
  submitOperatorCommand: ['POST', '/v1/positions/{episodeId}/operator-commands', true],
  listOperatorCommands: ['GET', '/v1/positions/{episodeId}/operator-commands'],
};

export const operationIds = Object.keys(routes) as OperationId[];


// ---- authentication state: after a 401 nothing is requested again until reload ----

let unauthorized = false;
const authListeners = new Set<() => void>();
/**
 * Idempotency keys of actions whose outcome is not yet known, so that a prompt retry of the same request reuses them.
 * An entry lives only `PENDING_TTL_MS`: a later identical action (another click on Pause or Cancel working minutes
 * later) is a new gesture and must not replay the stored result of the first one. Callers that know the gesture pass
 * `idempotencyKey` explicitly.
 */
const pending = new Map<string, { key: string; at: number }>();
export const PENDING_TTL_MS = 30_000;
const pendingKey = (action: string): string | undefined => {
  const entry = pending.get(action);
  if (!entry) return undefined;
  if (Date.now() - entry.at > PENDING_TTL_MS) {
    pending.delete(action);
    return undefined;
  }
  return entry.key;
};

export const isUnauthorized = () => unauthorized;

// ---- rate limit (429): one client-wide cool-down for reads -------------------------------------------------------

/** Retry-After when the server sends none (it always should). */
const DEFAULT_RETRY_AFTER_MS = 5_000;
/** up to this much random delay on top of Retry-After, so the tabs of one tenant do not come back in step */
const JITTER_MS = 1_500;
let coolUntil = 0;
const coolListeners = new Set<() => void>();

/** Until when (ms since the epoch) reads wait after a 429; 0 or a past time when they may go. */
export const readsCoolUntil = (): number => coolUntil;
/** Listens to the start and end of a read cool-down. */
export function onCoolDown(listener: () => void): () => void {
  coolListeners.add(listener);
  return () => void coolListeners.delete(listener);
}
let coolTimer: ReturnType<typeof setTimeout> | undefined;
function coolDown(ms: number): void {
  const until = Date.now() + ms + Math.floor(Math.random() * JITTER_MS);
  if (until <= coolUntil) return;
  coolUntil = until;
  clearTimeout(coolTimer);
  coolTimer = setTimeout(() => coolListeners.forEach((l) => l()), until - Date.now());
  coolListeners.forEach((l) => l());
}
/** Waits out the read cool-down (a 429's Retry-After plus jitter). */
export async function readGate(signal?: AbortSignal): Promise<void> {
  while (Date.now() < coolUntil) {
    await new Promise((done) => setTimeout(done, coolUntil - Date.now()));
    if (signal?.aborted) return;
  }
}

function retryAfterOf(response: Response, json: any): number {
  const header = response.headers?.get?.('Retry-After');
  const seconds = header !== null && header !== undefined && header !== '' ? Number(header) : Number.NaN;
  if (Number.isFinite(seconds) && seconds >= 0) return Math.max(1, seconds) * 1000;
  const at = header ? Date.parse(header) : Number.NaN;
  if (Number.isFinite(at)) return Math.max(1000, at - Date.now());
  const body = Number(json?.retry_after_seconds);
  return Number.isFinite(body) && body > 0 ? body * 1000 : DEFAULT_RETRY_AFTER_MS;
}

/**
 * Called on every LIVE_DISABLED answer (R5-5): the live gate refused, so what the tab knows about live access (the
 * locked banner, the live account) is stale. The store re-reads `me` and `liveAccess`.
 */
const liveDisabledListeners = new Set<() => void>();
export function onLiveDisabled(listener: () => void): () => void {
  liveDisabledListeners.add(listener);
  return () => void liveDisabledListeners.delete(listener);
}
export function onAuthChange(listener: () => void): () => void {
  authListeners.add(listener);
  return () => void authListeners.delete(listener);
}
function setUnauthorized(value: boolean): void {
  if (unauthorized === value) return;
  unauthorized = value;
  authListeners.forEach((l) => l());
}
const resetListeners = new Set<() => void>();
/** Module caches that a page reload would empty register here, so `resetClient` empties them too. */
export function onClientReset(listener: () => void): void {
  resetListeners.add(listener);
}
/** Test seam; a page reload does the same. */
export function resetClient(): void {
  resetListeners.forEach((l) => l());
  setUnauthorized(false);
  pending.clear();
  gestureKeys.clear();
  planCache.clear();
  coolUntil = 0;
  clearTimeout(coolTimer);
}

function buildUrl(path: string, params: Record<string, unknown>): string {
  const rest = new Map(Object.entries(params).filter(([, v]) => v !== undefined && v !== null));
  const url = path.replace(/\{(\w+)\}/g, (_, name: string) => {
    const value = rest.get(name);
    rest.delete(name);
    return encodeURIComponent(String(value));
  });
  const query = new URLSearchParams([...rest].map(([k, v]) => [k, String(v)])).toString();
  return query ? url + '?' + query : url;
}

async function request(op: OperationId, params: object = {}, body?: unknown, opts: RequestOptions = {}) {
  if (unauthorized && op !== 'completeSetup') throw new ApiError(401, 'UNAUTHENTICATED', copy.shell.signIn);
  const [method, path, idempotent] = routes[op];
  const url = buildUrl(path, params as Record<string, unknown>);
  const payload = body === undefined ? undefined : JSON.stringify(body);
  const headers: Record<string, string> = { Accept: 'application/json' };
  if (payload !== undefined) headers['Content-Type'] = 'application/json';
  if (opts.ifMatch !== undefined)
    headers['If-Match'] = typeof opts.ifMatch === 'number' ? `"${opts.ifMatch}"` : opts.ifMatch;
  const action = `${method} ${url} ${payload ?? ''}`;
  if (idempotent) {
    const key = opts.idempotencyKey ?? pendingKey(action) ?? nonce();
    pending.set(action, { key, at: Date.now() });
    headers['Idempotency-Key'] = key;
  }

  // reads wait out a 429's Retry-After (plus jitter) instead of adding to the storm; a person's actions are never held
  // here: the server gives them their own budget, and an action refused with 429 says so (below)
  const read = method === 'GET';
  if (read) await readGate(opts.signal);

  let response: Response;
  try {
    response = await fetch(url, { method, headers, body: payload, credentials: 'same-origin', signal: opts.signal });
  } catch (cause) {
    if (opts.signal?.aborted) throw cause;
    throw new ApiError(0, 'UNAVAILABLE', copy.common.unreachable);
  }
  const text = await response.text();
  let json: any;
  try {
    json = text ? JSON.parse(text) : undefined;
  } catch {
    json = undefined;
    if (response.ok) throw new ApiError(response.status, 'INTERNAL', copy.common.requestFailed);
  }
  if (response.status === 429) {
    // nothing was done: the retry must be the same request, so the idempotency key is kept until after Retry-After
    const wait = retryAfterOf(response, json);
    if (idempotent) {
      const entry = pending.get(action);
      if (entry) entry.at = Date.now() + wait;
    }
    if (read) coolDown(wait);
    const seconds = Math.ceil(wait / 1000);
    throw new ApiError(
      429,
      json?.code ?? 'RATE_LIMITED',
      read ? copy.common.readLimited(seconds) : copy.common.actionLimited(seconds),
      [],
      undefined,
      json?.retry_class ?? 'safe',
      wait,
    );
  }
  // a server error leaves the outcome unknown
  if (response.status < 500) pending.delete(action);
  // the plan grid of a decision is stale after an answer to it, after any 409, and after a 412 stale terms digest
  // (rulings §1, §21)
  if (DECISION_ANSWERS.has(op) && (response.ok || response.status === 409 || response.status === 412))
    invalidatePlanOptions({ decisionId: String((params as { decisionId?: unknown }).decisionId ?? '') });
  if (response.ok) {
    if (op === 'completeSetup') setUnauthorized(false);
    return json;
  }
  if (response.status === 401) setUnauthorized(true);
  if (json?.code === 'LIVE_DISABLED') liveDisabledListeners.forEach((l) => l());
  throw new ApiError(
    response.status,
    json?.code ?? 'INTERNAL',
    json?.message ?? copy.common.requestFailed,
    json?.violations ?? [],
    json?.current,
    json?.retry_class,
  );
}

export const api = Object.fromEntries(
  operationIds.map((op) => [
    op,
    (params?: object, body?: unknown, opts?: RequestOptions) => request(op, params, body, opts),
  ]),
) as unknown as Api;

// ---- plan options: one grid per decision, cached until the run moves (A §7, rulings §1) ----------------------------

type PlanOptionsX = Schemas['PlanOptions'];
type PlanPointX = Schemas['PlanPoint'];
const DECISION_ANSWERS = new Set<OperationId>(['approveDecision', 'declineDecision', 'requoteDecision']);
interface PlanEntry {
  /** the grid, valid for its (decision_id, proposal_digest, mandate_revision) until invalidated */
  options: PlanOptionsX | null;
  inflight: Promise<PlanOptionsX> | null;
  runId: string | undefined;
  /** bumped by every invalidation: a response requested before it is not cached */
  gen: number;
}
const planCache = new Map<string, PlanEntry>();

/**
 * Drops cached plan grids: one decision's, every decision of a run, or all of them. Call it on every run SSE event
 * (the grid follows the run clock, the mandate and the account); the client calls it itself after an answer to the
 * decision and after any 409 or 412 from one.
 */
export function invalidatePlanOptions(match: { decisionId?: string; runId?: string } = {}): void {
  for (const [id, entry] of planCache) {
    const hit = match.decisionId !== undefined ? id === match.decisionId : match.runId !== undefined ? entry.runId === match.runId : true;
    if (!hit) continue;
    entry.options = null;
    entry.inflight = null;
    entry.gen += 1;
  }
}

export interface PlanOptionsRequest extends RequestOptions {
  /** the run of the decision: `invalidatePlanOptions({ runId })` then drops this grid */
  runId?: string;
  /** what the caller knows of the decision; a cached grid of another digest or mandate revision is refetched */
  expect?: { proposal_digest?: string; mandate_revision?: number };
  /** skip the cache (the response still refreshes it) */
  fresh?: boolean;
}

function planOptions(decisionId: string, opts: PlanOptionsRequest = {}): Promise<PlanOptionsX> {
  const { runId, expect, fresh, ...req } = opts;
  let entry = planCache.get(decisionId);
  if (!entry) {
    entry = { options: null, inflight: null, runId, gen: 0 };
    planCache.set(decisionId, entry);
  }
  if (runId !== undefined) entry.runId = runId;
  const o = entry.options;
  const matches =
    !!o &&
    o.decision_id === decisionId &&
    (expect?.proposal_digest === undefined || o.proposal_digest === expect.proposal_digest) &&
    (expect?.mandate_revision === undefined || o.mandate_revision === expect.mandate_revision);
  if (!fresh && matches) return Promise.resolve(o!);
  if (!fresh && entry.inflight && !expect) return entry.inflight;
  const gen = entry.gen;
  const target = entry;
  const p = (request('getPlanOptions', { decisionId }, undefined, req) as Promise<PlanOptionsX>).then(
    (value) => {
      if (target.gen === gen) target.options = value;
      if (target.inflight === p) target.inflight = null;
      return value;
    },
    (error: unknown) => {
      if (target.inflight === p) target.inflight = null;
      throw error;
    },
  );
  entry.inflight = p;
  return p;
}

/**
 * The `plan_override` of an approval (A §4.3): the selected point's stop, Target 2 and terms digest, or undefined for the
 * crew point (the crew's terms are no override). `target2` is the selected point's value, null only when the plan has
 * no second target.
 */
export function planOverrideOf(options: Pick<PlanOptionsX, 'crew' | 'bounds'>, point: PlanPointX | null | undefined): Schemas['PlanOverride'] | undefined {
  if (!point) return undefined;
  const crew = options.crew;
  if (point.is_crew || (point.stop_trigger === crew.stop_trigger && point.target2 === crew.target2)) return undefined;
  return { stop_trigger: point.stop_trigger, target2: options.bounds.target2 === null ? null : point.target2, terms_digest: point.terms_digest };
}

/** The approval's idempotency key (rulings §1): `approve:{terms_digest ?? 'crew'}`. */
export const approveKeyOf = (override: Schemas['PlanOverride'] | undefined | null): string => 'approve:' + (override?.terms_digest ?? 'crew');

// ---- positional wrappers for the Ennead screens --------------------------------------------------------------

type Opts = RequestOptions | undefined;
const call = <K extends OperationId>(op: K, params: object = {}, body?: unknown, opts?: Opts) =>
  request(op, params, body, opts) as Promise<Result<K>>;

/** Ranges of the equity chart. */
export type EquityRange = '1W' | '1M' | '3M';

/**
 * The calls the Ennead screens make most, with positional arguments and the generated result types. Everything
 * here is also reachable as `api.<operationId>`. `environment` on run reads makes the server answer 404 for a run
 * of the other book (no cross-mode reads).
 */
export const apiX = {
  getMe: (opts?: Opts) => call('getMe', {}, undefined, opts),
  getPreferences: (opts?: Opts) => call('getPreferences', {}, undefined, opts),
  /** a full body: `theme` and `watchlist` are part of the preferences */
  putPreferences: (body: Body<'putPreferences'>, opts?: Opts) => call('putPreferences', {}, body, opts),
  listActivity: (params: { cursor?: string; limit?: number } = {}, opts?: Opts) => call('listActivity', params, undefined, opts),
  getAccountSummary: (accountId: string, opts?: Opts) => call('getAccountSummary', { accountId }, undefined, opts),
  /** `anchor` = index of the pinned comparison point: the response then carries `change[]` and `change_pct[]` against it. */
  getEquityHistory: (accountId: string, range: EquityRange, anchor?: number, opts?: Opts) =>
    call('getEquityHistory', { accountId, range, anchor }, undefined, opts),
  getLatestOpportunities: (accountId: string, opts?: Opts) => call('getLatestOpportunities', { accountId }, undefined, opts),
  listOrders: (accountId: string, opts?: Opts) => call('listOrders', { accountId }, undefined, opts),
  previewFlatten: (accountId: string, opts?: Opts) => call('previewFlatten', { accountId }, undefined, opts),
  getPerformance: (accountId: string, opts?: Opts) => call('getPerformance', { accountId }, undefined, opts),
  listStrategyVersions: (opts?: Opts) => call('listStrategyVersions', {}, undefined, opts),
  getRunSnapshot: (runId: string, environment?: Environment, opts?: Opts) =>
    call('getRunSnapshot', { runId, environment }, undefined, opts),
  getRunReceipt: (runId: string, environment?: Environment, opts?: Opts) =>
    call('getRunReceipt', { runId, environment }, undefined, opts),

  // Ennead_8 (A §4.2–§4.6)
  /**
   * The whole plan grid of a decision (`getPlanOptions`), cached per decision for its (decision_id, proposal_digest,
   * mandate_revision). Invalidate it with `invalidatePlanOptions` on run SSE events; answers, 409s and 412s invalidate it here.
   */
  planOptions,
  /** an approval; `body.plan_override` carries a moved stop or Target 2 (send `planOverrideOf(options, point)`) */
  approveDecision: (decisionId: string, body: Body<'approveDecision'>, opts?: Opts) => call('approveDecision', { decisionId }, body, opts),
  /** the run's evidence cards (`getRunEvidence`); `bar` omitted = the run clock's visible bar */
  runEvidence: (runId: string, bar?: number, environment?: Environment, opts?: Opts) =>
    call('getRunEvidence', { runId, bar, environment }, undefined, opts),
  /** what needs the person (`getAttention`): the Desk queue and Ask's "What needs me" */
  getAttention: (accountId: string, opts?: Opts) => call('getAttention', { accountId }, undefined, opts),

  // live access: user session only
  getLiveAccess: (opts?: Opts) => call('getLiveAccess', {}, undefined, opts),
  putLiveAccessBroker: (body: Body<'putLiveAccessBroker'>, opts?: Opts) => call('putLiveAccessBroker', {}, body, opts),
  putLiveAccessLimits: (body: Body<'putLiveAccessLimits'>, opts?: Opts) => call('putLiveAccessLimits', {}, body, opts),
  putLiveAccessAuthority: (body: Body<'putLiveAccessAuthority'>, opts?: Opts) => call('putLiveAccessAuthority', {}, body, opts),
  /** fresh terms for an expired Market decision: a NEW Market run whose decision needs your approval (`run_id`) */
  requoteMarketRun: (runId: string, opts?: Opts) => call('requoteMarketRun', { runId }, undefined, opts),
  listStrategyApprovals: (opts?: Opts) => call('listStrategyApprovals', {}, undefined, opts),
  /** `confirm` is exactly "APPROVE <id>"; `content_digest` is the digest the user was shown (409 once it changed) */
  approveStrategyVersion: (strategyVersionId: string, body: Body<'approveStrategyVersion'>, opts?: Opts) =>
    call('approveStrategyVersion', { strategyVersionId }, body, opts),
  withdrawStrategyVersion: (strategyVersionId: string, reason: string, opts?: Opts) =>
    call('withdrawStrategyVersion', { strategyVersionId }, { reason }, opts),
  /** stored calibrations, newest first; the filter feeds the strategy card dialog */
  listCalibrations: (query: { symbol?: string; strategy_version_id?: string; status?: string } = {}, opts?: Opts) =>
    call('listCalibrations', query, undefined, opts),
  getCalibration: (calibrationId: string, opts?: Opts) => call('getCalibration', { calibrationId }, undefined, opts),
  /** `confirm` is exactly the calibration's `approve_phrase`; `digest` is the one the user reviewed (409 otherwise) */
  approveCalibration: (calibrationId: string, body: Body<'approveCalibration'>, opts?: Opts) =>
    call('approveCalibration', { calibrationId }, body, opts),
  revokeCalibration: (calibrationId: string, note?: string, opts?: Opts) =>
    call('revokeCalibration', { calibrationId }, note ? { note } : {}, opts),

  /** the server checks `confirm` is exactly "GO LIVE" */
  unlockLiveAccess: (confirm: 'GO LIVE' = 'GO LIVE', opts?: Opts) => call('unlockLiveAccess', {}, { confirm }, opts),
  revokeLiveAccess: (reason: string, opts?: Opts) => call('revokeLiveAccess', {}, { reason }, opts),

  // safety controls
  getAccountGuards: (accountId: string, opts?: Opts) => call('getAccountGuards', { accountId }, undefined, opts),
  putAccountGuards: (accountId: string, body: Body<'putAccountGuards'>, opts?: Opts) =>
    call('putAccountGuards', { accountId }, body, opts),
  /** same as `putAccountGuards` */
  putGuards: (accountId: string, body: Body<'putAccountGuards'>, opts?: Opts) => call('putAccountGuards', { accountId }, body, opts),
  cancelWorkingOrders: (accountId: string, reason?: string, opts?: Opts) =>
    call('cancelWorkingOrders', { accountId }, reason ? { reason } : {}, opts),

  // model routing
  listModelCatalog: (opts?: Opts) => call('listModelCatalog', {}, undefined, opts),
  getModelRoutingSummary: (environment?: Environment, opts?: Opts) =>
    call('getModelRoutingSummary', { environment }, undefined, opts),
  listModelRoutingPresets: (environment?: Environment, opts?: Opts) =>
    call('listModelRoutingPresets', { environment }, undefined, opts),
  /** stages the preset as drafts of the roles it changes; returns the profiles */
  stageModelRoutingPreset: (presetKey: string, environment?: Environment, opts?: Opts) =>
    call('stageModelRoutingPreset', { presetKey, environment }, undefined, opts),
  discardModelRouting: (environment?: Environment, opts?: Opts) => call('discardModelRouting', { environment }, undefined, opts),
  /** tests every staged draft, then publishes all or none */
  publishModelRouting: (environment?: Environment, opts?: Opts) => call('publishModelRouting', { environment }, undefined, opts),
};

// ---- one idempotency key per gesture, kept across a retry -----------------------------------------------------

const gestureKeys = new Map<string, string>();

/**
 * Sends a person's action with an idempotency key that survives a rate-limit refusal: after a 429 (nothing was done;
 * Retry-After says when to come back) pressing the button again sends the same request with the same key. Any other
 * answer ends the gesture, so a later press is a new one (R5-4: also after an unknown outcome).
 */
export async function withGestureKey<T>(gesture: string, send: (idempotencyKey: string) => Promise<T>): Promise<T> {
  const key = gestureKeys.get(gesture) ?? nonce();
  gestureKeys.set(gesture, key);
  try {
    const result = await send(key);
    gestureKeys.delete(gesture);
    return result;
  } catch (error) {
    if (!(error instanceof ApiError && error.status === 429)) gestureKeys.delete(gesture);
    throw error;
  }
}
