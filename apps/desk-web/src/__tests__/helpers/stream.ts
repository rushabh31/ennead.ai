/** Test support for the run stream: contract example data and a fake API, store and EventSource. */
import { cleanup } from '@testing-library/react';
import { useSyncExternalStore } from 'react';
import fresh from '../../../../../contracts/examples/fresh-install.json';
import session from '../../../../../contracts/test-vectors/earnings-session.json';
import { resetUi } from '../../room/uiState';
import { closeDialog } from '../../shell/dialog';

/* eslint-disable @typescript-eslint/no-explicit-any */
export type Json = any;

const clone = <T,>(v: T): T => JSON.parse(JSON.stringify(v)) as T;

export const RUN_ID = '00000000-0000-4000-8000-000000001042';
export const DECISION_ID = '00000000-0000-4000-8000-00000000d042';
export const ACCOUNT_ID = '00000000-0000-4000-8000-000000000002';

const ROLES = session.roles as Json[];
const PROVIDER_OF_ROLE = [0, 1, 4, 2, 0, 3, 0, 4, 5];

export function providers(): Json[] {
  return clone((fresh as Json).listProviders.items).map((p: Json, i: number) => ({
    ...p,
    id: 'prov-' + i,
    endpoint: new URL(p.endpoint).href,
  }));
}

export function profiles(): Json[] {
  const list = providers();
  return ROLES.map((r, i) => {
    const provider = list[PROVIDER_OF_ROLE[i]!];
    return {
      profile_id: 'paper.' + r.key,
      role: r.key,
      index: i,
      name: r.name,
      duty: r.duty,
      allowed_tools: [...r.tools],
      published: {
        provider: provider.id,
        model: provider.models[0],
        reason: 'default',
        output: 1800,
        cap: '0.08',
        day: '3.00',
        timeout: 15,
        prompt: r.duty + '. Return a cited structured result.',
        fallback: '',
        tools: [...r.tools],
        rounds: 2,
        retries: 1,
        context: 8192,
        memory: 'Run and mandate',
        rev: 1,
        digest: 'sha256:' + 'a'.repeat(64),
      },
      draft: null,
      draft_tested: false,
    };
  });
}

export function run(over: Json = {}): Json {
  const base = clone((fresh as Json).listRuns.items[0]);
  const profileList = profiles();
  return {
    ...base,
    decision_id: DECISION_ID,
    profile_pins: profileList.map((p) => ({
      role: p.role,
      profile_id: p.profile_id,
      revision: 1,
      provider_type: 'fixture',
      model: p.published.model,
      tools: p.published.tools,
    })),
    ...over,
  };
}

export const bars: Json[] = (session.bars as Json).rows.map(([bar, open, high, low, close]: Json[]) => ({
  bar,
  open,
  high,
  low,
  close,
}));

const TYPES = [
  'snapshot.pinned', 'evidence.verified', 'features.checked', 'payoff.estimated', 'strategy.selected',
  'stress.tested', 'proposal.created', 'order.acknowledged', 'fill.booked', 'fill.booked', 'position.reviewed',
  'exit.triggered', 'fill.booked', 'exit.triggered', 'fill.booked', 'receipt.published',
];

/** The 16 `expected_tape` rows as canonical envelopes; row i has seq i + 1. */
export const tape: Json[] = (session.expected_tape as Json[]).map(([bar, role, kind, title, detail, qty, price], i) => ({
  schema_version: 1,
  event_id: 'event-' + i,
  type: TYPES[i],
  seq: i + 1,
  run_id: RUN_ID,
  account_id: ACCOUNT_ID,
  environment: 'paper',
  producer: role < 0 ? 'account.gateway' : 'research.' + ROLES[role].key,
  occurred_at: '2026-11-20T15:10:00Z',
  recorded_at: '2026-11-20T15:10:00Z',
  evidence_refs: role === 1 ? ['E-14@1'] : [],
  summary: detail,
  payload: {},
  display: { bar, role, kind, title, detail, qty, price },
  tape: true,
}));

export function decision(over: Json = {}): Json {
  return {
    ...clone((fresh as Json).getDecision),
    decision_id: DECISION_ID,
    run_id: RUN_ID,
    proposal_digest: 'sha256:' + 'b'.repeat(64),
    proposal: { account_id: ACCOUNT_ID, environment: 'paper', run_id: RUN_ID },
    ...over,
  };
}

export function snapshot(over: Json = {}): Json {
  const base = clone((fresh as Json).getRunSnapshot);
  return {
    run: run(),
    clock: base.clock,
    session_label: base.session_label,
    instrument: base.instrument,
    bars,
    events: tape.slice(0, 7),
    role_states: base.role_states,
    last_seq: 7,
    decision: decision(),
    spend: base.spend,
    waiting_for: base.waiting_for,
    live_authority: false,
    position: null,
    ...over,
  };
}

export function equityHistory(range: '1W' | '1M' | '3M'): Json {
  const n = { '1W': 7, '1M': 30, '3M': 65 }[range];
  const slope = { '1W': 36, '1M': 24, '3M': 20 }[range];
  const move = (i: number) => Math.sin(i * 1.4) * 70 + Math.cos(i * 0.46) * 85 + Math.sin(i * 2.2) * 35 + i * slope;
  const end = 25884.6;
  const axis = { '1W': ['Nov 14', 'Nov 17', 'Nov 20'], '1M': ['Oct 22', 'Nov 05', 'Nov 20'], '3M': ['Sep 17', 'Oct 19', 'Nov 20'] };
  return {
    range,
    currency: 'USD',
    illustrative: true,
    end: '25884.60',
    points: Array.from({ length: n }, (_, i) => (end + move(i) - move(n - 1)).toFixed(6)),
    axis_labels: axis[range],
  };
}


export function storeData(): Json {
  const f = clone(fresh) as Json;
  return {
    me: f.getMe,
    prefs: f.getPreferences,
    summary: f.getAccountSummary,
    mandates: f.listMandates.items,
    runs: [run()],
    activity: f.listActivity.items,
    providers: providers(),
    profiles: profiles(),
    connections: f.listConnections.items.map((c: Json, i: number) => ({ ...c, connection_id: 'conn-' + i })),
    evaluations: [],
    candidates: f.getLatestOpportunities,
    mode: 'paper',
  };
}

export function handlers(): Record<string, (...args: Json[]) => Json> {
  const f = clone(fresh) as Json;
  return {
    getRunSnapshot: () => snapshot(),
    getDecision: () => decision(),
    getPerformance: () => f.getPerformance,
    getEquityHistory: (p: Json) => equityHistory(p.range ?? '1M'),
    listStrategyVersions: () => f.listStrategyVersions,
    getStrategyVersion: (p: Json) =>
      f.listStrategyVersions.items.find((v: Json) => v.strategy_version_id === p.strategyVersionId),
    getMandate: (p: Json) => f.listMandates.items.find((m: Json) => m.mandate_id === p.mandateId),
    getModelCapabilities: () => new Promise(() => {}),
    streamRunEvents: () => ({ items: [], last_seq: 7 }),
  };
}

// --- fake API and store (installed by each test file with vi.mock) -------------------------------

export const fake = {
  handlers: handlers(),
  calls: [] as { op: string; params: Json; body: Json; opts: Json }[],
  api: new Proxy({} as Record<string, unknown>, {
    get: (_t, op: string) => async (params: Json, body?: Json, opts?: Json) => {
      fake.calls.push({ op, params, body, opts });
      const handler = fake.handlers[op];
      if (!handler) throw new Error('no fake for ' + op);
      return clone0(await handler(params, body, opts));
    },
  }),
  of: (op: string) => fake.calls.filter((c) => c.op === op),
};

const clone0 = (v: Json) => (v === undefined ? v : clone(v));

let store: Json;
const storeListeners = new Set<() => void>();
export const refetched: string[][] = [];

export function setStore(patch: Json): void {
  store = { ...store, ...patch };
  storeListeners.forEach((l) => l());
}

export function useFakeStore(): Json {
  return useSyncExternalStore(
    (l) => {
      storeListeners.add(l);
      return () => void storeListeners.delete(l);
    },
    () => store,
  );
}

export class FakeEventSource {
  static all: FakeEventSource[] = [];
  url: string;
  closed = false;
  readyState = 0;
  onopen: ((e: Event) => void) | null = null;
  onerror: ((e: Event) => void) | null = null;
  private listeners: Record<string, ((e: Json) => void)[]> = {};
  constructor(url: string) {
    this.url = url;
    FakeEventSource.all.push(this);
  }
  addEventListener(type: string, fn: (e: Json) => void) {
    (this.listeners[type] ??= []).push(fn);
  }
  close() {
    this.closed = true;
    this.readyState = 2;
  }
  emit(type: 'trace' | 'clock' | 'run' | 'end', data: Json) {
    if (!this.closed) this.listeners[type]?.forEach((fn) => fn({ data: JSON.stringify(data) }));
  }
  static get last(): FakeEventSource {
    return FakeEventSource.all[FakeEventSource.all.length - 1]!;
  }
}

export function setup(patch: Json = {}): void {
  cleanup();
  closeDialog();
  resetUi();
  fake.handlers = handlers();
  fake.calls.length = 0;
  refetched.length = 0;
  FakeEventSource.all = [];
  (globalThis as Json).EventSource = FakeEventSource;
  storeListeners.clear();
  store = {
    ...storeData(),
    setMode: (mode: string) => setStore({ mode }),
    refetch: async (keys: string[]) => void refetched.push(keys),
    ...patch,
  };
  location.hash = '';
}
