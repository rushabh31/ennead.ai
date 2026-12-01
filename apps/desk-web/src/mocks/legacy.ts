/** The Vector-era mock (one paper account, contract examples). Kept for the screens that are not ported yet. */
import type { OperationId } from '../api/client';
import { bars, clone, digest, NOW, seed, session, uuid } from './seed';
import { Failure, requireReason } from './failure';
import { eventTypeOf, payloadOf } from './events';
import { createEventHub } from './sse';

type TapeRow = [bar: number, role: number, kind: string, title: string, detail: string, qty: number, price: string];
const TAPE = session.expected_tape as TapeRow[];
const STATUS_BY_BAR = session.status_by_bar as Record<string, string>;
const ACTIVE = ['Accepted', 'Partial fill', 'Open', 'Exiting'];
const TERMINAL = ['Closed', 'Declined', 'Abstained'];
const OPENING_CASH = 25884.6;
const FEE = 0.1;
const FILL_IDS = ['E1', 'E2', 'X1', 'X2'];
const SESSION_START = Date.parse('2026-11-20T15:00:00Z');
const barTime = (bar: number) => new Date(SESSION_START + bar * 60_000).toISOString().replace('.000', '');
const clockAt = (bar: number) => '10:' + String(bar).padStart(2, '0');
const money = (n: number) => n.toFixed(2);

interface RunState {
  run: any;
  bar: number;
  events: any[];
  speed: 1 | 2 | 4;
  paused: boolean;
  decisions: any[];
  canceled: Set<string>;
  elapsed: number;
}

export function createLegacyDesk(options: { autoPace?: boolean }) {
  const { data, profiles, run: seedRun } = seed();
  const mandates: any[] = clone(data.listMandates.items);
  const providers: any[] = clone(data.listProviders.items);
  const connections: any[] = clone(data.listConnections.items);
  const evaluations: any[] = [];
  const activity: any[] = clone(data.listActivity.items);
  let preferences = clone(data.getPreferences);
  const account = { paused: false, pause_epoch: 0, egress_enabled: true };
  let ids = 9000;

  const seeded: RunState = {
    run: seedRun,
    bar: 10,
    events: [],
    speed: 1,
    paused: false,
    decisions: [{ ...clone(data.getDecision), run_id: seedRun.run_id }],
    canceled: new Set(),
    elapsed: 0,
  };
  /** newest first */
  const states: RunState[] = [seeded];

  const hub = createEventHub((runId) => find(runId).events);

  function find(runId: string): RunState {
    const s = states.find((x) => x.run.run_id === runId);
    if (!s) throw new Failure(404, 'NOT_FOUND', 'Run not found.');
    return s;
  }
  const mandate = (id: string) => {
    const m = mandates.find((x) => x.mandate_id === id);
    if (!m) throw new Failure(404, 'NOT_FOUND', 'Mandate not found.');
    return m;
  };
  const log = (time: string, kind: string, message: string) => activity.unshift({ time, kind, message });

  function append(s: RunState, [bar, role, kind, title, detail, qty, price]: TapeRow) {
    const seq = s.events.length + 1;
    const producer = role < 0 ? 'paper.gateway' : 'research.' + profiles[role]!.role;
    s.events.push({
      schema_version: 1,
      event_id: uuid(++ids),
      type: eventTypeOf({ role, kind, title }),
      seq,
      tenant_id: data.getMe.tenant_id,
      account_id: s.run.account_id,
      run_id: s.run.run_id,
      environment: 'paper',
      parent_event_ids: [],
      correlation_id: s.run.run_id,
      producer,
      occurred_at: barTime(bar),
      recorded_at: barTime(bar),
      evidence_refs: [],
      summary: title,
      payload: payloadOf({ role, kind, title }),
      tape: true,
      display: { bar, role, kind, title, detail, qty, price },
    });
    hub.emit(s.run.run_id, 'trace', s.events.at(-1), seq);
  }

  TAPE.filter((e) => e[0] <= 10).forEach((e) => append(seeded, e));

  const pendingDecision = (s: RunState) => s.decisions.find((d) => d.status === 'pending_approval');

  function runClock(s: RunState) {
    return {
      clock_kind: 'simulated',
      bar: s.bar,
      last_bar: 23,
      session_start: barTime(0),
      now: barTime(s.bar),
      pace_mode: 'stream',
      pace_ms: 1800,
      speed: s.speed,
      paused: s.paused,
      awaiting: pendingDecision(s) ? 'approval' : null,
      terminal: TERMINAL.includes(s.run.status),
    };
  }

  const holdings = (s: RunState) => {
    const fills = s.events.map((e) => e.display).filter((d) => d.qty && d.bar <= s.bar);
    return {
      fills,
      shares: fills.reduce((n, f) => n + f.qty, 0),
      cash: fills.reduce((n, f) => n - f.qty * Number(f.price) - FEE, 0),
    };
  };
  const reservedBy = (s: RunState) =>
    s.run.status === 'Accepted' ? 2003 : s.run.status === 'Partial fill' ? 1202.9 : 0;

  function publish(s: RunState) {
    s.run.shares_held = holdings(s).shares;
    hub.emit(s.run.run_id, 'clock', runClock(s));
    hub.emit(s.run.run_id, 'run', s.run);
  }

  function openDecision(s: RunState) {
    const base = clone(data.getDecision);
    s.decisions.push({ ...base, decision_id: uuid(++ids), run_id: s.run.run_id, expires_at: barTime(11) });
    s.run.decision_id = s.decisions.at(-1).decision_id;
  }

  /** Moves the simulated clock bar by bar; it holds at 10 while an approval is awaited. */
  function advance(to: number, runId = seedRun.run_id) {
    const s = find(runId);
    while (s.bar < Math.min(to, 23) && !TERMINAL.includes(s.run.status) && !pendingDecision(s)) {
      const bar = ++s.bar;
      const status = STATUS_BY_BAR[bar];
      if (status && bar > 10) s.run.status = status;
      for (const e of TAPE.filter((e) => e[0] === bar)) {
        append(s, e);
        log(barTime(bar), 'Paper trace', `${s.run.display_id} · ${clockAt(bar)} ET · ${e[3]}`);
      }
      if (bar === 10) {
        s.run.status = 'Review ready';
        openDecision(s);
        if (mandate(s.run.mandate_id).authority === 'auto_paper') pendingDecision(s).status = 'auto_authorized';
        log(barTime(bar), 'Research', `${s.run.display_id} · Review ready`);
      }
      publish(s);
    }
  }

  /** The prototype's entry gates. */
  function gate(m: any, s?: RunState): string {
    if (m.paused) return 'Mandate is paused.';
    if (account.paused) return 'Mandate is paused.';
    if (m.authority === 'research_only') return 'Research-only mandate.';
    if (m.strategy !== 'Event continuation') return 'Strategy outside the approved mandate.';
    if (Number(m.capital) < 2003 || Number(summary().available) < 2003) return 'Insufficient capital to reserve $2,003.';
    if (Number(m.planned_loss) < 24.8 || Number(m.stress_limit) < 46.6 || Number(m.daily_loss) < 24.8)
      return 'Proposed exposure exceeds a loss limit.';
    if (Number(m.daily_model_budget) < 0.84) return 'Fixture cost exceeds mandate model budget.';
    if (states.some((x) => x !== s && x.run.mandate_id === m.mandate_id && ACTIVE.includes(x.run.status)))
      return 'This mandate has an outstanding order.';
    return '';
  }

  function decision(id: string): { s: RunState; d: any } {
    for (const s of states) {
      const d = s.decisions.find((x) => x.decision_id === id);
      if (d) return { s, d };
    }
    throw new Failure(404, 'NOT_FOUND', 'Decision not found.');
  }

  const disposition = (s: RunState, d: any, value: string, replayed: boolean) => ({
    decision_id: d.decision_id,
    disposition: value,
    run_status: s.run.status,
    intent_id: value === 'declined' ? null : uuid(Number(s.run.display_id.slice(2))),
    replayed,
  });

  function approve(id: string) {
    const { s, d } = decision(id);
    if (d.status === 'approved') return disposition(s, d, 'approved', true);
    if (d.status === 'expired') throw new Failure(410, 'EXPIRED', 'The proposal expired.');
    if (d.status !== 'pending_approval') throw new Failure(409, 'CONFLICT', 'This proposal is no longer pending.');
    const reason = gate(mandate(s.run.mandate_id), s);
    if (reason) throw new Failure(422, 'POLICY_REJECTED', reason);
    d.status = 'approved';
    s.paused = false;
    advance(11, s.run.run_id);
    return disposition(s, d, 'approved', false);
  }

  function decline(id: string) {
    const { s, d } = decision(id);
    if (d.status === 'declined') return disposition(s, d, 'declined', true);
    if (d.status !== 'pending_approval') throw new Failure(409, 'CONFLICT', 'This proposal is no longer pending.');
    d.status = 'declined';
    s.run.status = 'Declined';
    s.run.reason = 'User declined the proposal. No order was submitted.';
    append(s, [10, -1, 'Gate', 'Proposal declined', 'No paper order was sent.', 0, '0']);
    log(NOW, 'Execution', `${s.run.display_id} · Declined`);
    publish(s);
    return disposition(s, d, 'declined', false);
  }

  const approveSeed = () => approve(seeded.run.decision_id);

  function finishRun(status: 'Closed' | 'Declined') {
    if (status === 'Declined') return void decline(seeded.run.decision_id);
    approveSeed();
    advance(23);
  }

  const closedCount = () => states.filter((s) => s.run.status === 'Closed').length;

  function summary() {
    const live = states.filter((s) => ACTIVE.includes(s.run.status));
    const closed = closedCount();
    const cash = OPENING_CASH + closed * 27.4 + live.reduce((n, s) => n + holdings(s).cash, 0);
    const reserved = live.reduce((n, s) => n + reservedBy(s), 0);
    const equity = cash + live.reduce((n, s) => n + holdings(s).shares * Number(bars[s.bar]!.close), 0);
    return {
      ...data.getAccountSummary,
      daily_loss: null,
      equity: money(equity),
      cash: money(cash),
      reserved: money(reserved),
      available: money(cash - reserved),
      net_trade_contribution: money(closed * 26.4),
      closed_trades: closed,
      open_shares: live.reduce((n, s) => n + holdings(s).shares, 0),
      active_mandates: mandates.filter((m) => !m.paused && m.status === 'active').length,
      configured_mandates: mandates.length,
      pending_approvals: states.filter(pendingDecision).length,
      partial_fill_unprotected: live.some((s) => s.run.status === 'Partial fill'),
      watermark: states.reduce((n, s) => n + s.events.length, 0),
    };
  }

  const allocated = (m: any) => {
    const reserved = states.filter((s) => s.run.mandate_id === m.mandate_id).reduce((n, s) => n + reservedBy(s), 0);
    return { ...m, allocation: { available: money(Number(m.capital) - reserved), reserved: money(reserved) } };
  };

  function equityHistory(range: '1W' | '1M' | '3M') {
    const n = { '1W': 7, '1M': 30, '3M': 65 }[range];
    const slope = { '1W': 36, '1M': 24, '3M': 20 }[range];
    const move = (i: number) => Math.sin(i * 1.4) * 70 + Math.cos(i * 0.46) * 85 + Math.sin(i * 2.2) * 35 + i * slope;
    const end = OPENING_CASH + closedCount() * 27.4;
    return {
      range,
      currency: 'USD',
      illustrative: true,
      end: money(end),
      points: Array.from({ length: n }, (_, i) => (end + move(i) - move(n - 1)).toFixed(6)),
      axis_labels: [
        range === '1W' ? 'Nov 14' : range === '1M' ? 'Oct 22' : 'Sep 17',
        range === '1W' ? 'Nov 17' : range === '1M' ? 'Nov 05' : 'Oct 19',
        'Nov 20',
      ],
    };
  }

  function orderSummary(s: RunState) {
    const bought = holdings(s).fills.filter((f) => f.qty > 0).reduce((n, f) => n + f.qty, 0);
    const working = ['Accepted', 'Partial fill'].includes(s.run.status);
    const intent = uuid(Number(s.run.display_id.slice(2)));
    const canceled = s.canceled.has(intent);
    return {
      intent_id: intent,
      kind: 'entry',
      side: 'buy',
      order_type: 'limit',
      quantity: 40,
      filled_qty: bought,
      leaves_qty: working ? 40 - bought : 0,
      state: canceled ? 'cancel_pending' : !working ? 'filled' : bought ? 'partially_filled' : 'acknowledged',
      limit_price: '50.05',
      stop_price: null,
      broker_order_id: 'SIM-' + s.run.display_id,
      gateway: 'Local simulator',
      cancelable: working && !canceled,
      cancel_disposition: null,
    };
  }

  const orders = () => ({
    items: states
      .filter((s) => ACTIVE.includes(s.run.status) || s.run.status === 'Closed')
      .map((s) => {
        const { shares } = holdings(s);
        const unprotected = s.run.status === 'Partial fill';
        const reserved = reservedBy(s);
        return {
          run_id: s.run.run_id,
          display_id: s.run.display_id,
          instrument: 'KITE',
          status: s.run.status,
          shares_held: shares,
          orders: [orderSummary(s)],
          protection: {
            confirmed_qty: unprotected ? 0 : shares,
            desired_qty: shares,
            uncovered_qty: unprotected ? shares : 0,
            last_confirmed_at: null,
          },
          reservation: { reserved: reserved ? '2003.00' : '0.00', remaining: money(reserved), state: reserved ? 'held' : 'released' },
          unknown_submissions: 0,
        };
      }),
    account: { ...account },
    broker_read_at: null,
    open_breaks: 0,
  });

  function receipt(s: RunState) {
    if (!TERMINAL.includes(s.run.status)) throw new Failure(404, 'NOT_FOUND', 'No receipt yet.');
    const { $comment: _, ...expected } = session.expected_receipt as Record<string, any>;
    const trade = s.run.status === 'Closed';
    const zero = Object.fromEntries(
      Object.entries(expected).map(([k, v]) => [k, typeof v === 'string' && /^\d+\.\d\d$/.test(v) ? '0.00' : v]),
    );
    return {
      ...(trade ? expected : { ...zero, unique_executions: 0 }),
      schema_version: 1,
      receipt_kind: trade ? 'trade' : s.run.status === 'Declined' ? 'declined' : 'abstained',
      run_id: s.run.run_id,
      display_id: s.run.display_id,
      decision_id: s.run.decision_id,
      revision: 1,
      status: 'final',
      simulation_label: 'Paper receipt · Simulated execution (local simulator, seeded fill schedule earnings-session-v1)',
      execution_source: trade ? 'simulation' : 'none',
      ...(trade ? {} : { reason: s.run.reason }),
      fills: trade
        ? holdings(s).fills.map((f, i) => ({
            execution_id: FILL_IDS[i],
            side: f.qty > 0 ? 'buy' : 'sell',
            quantity: Math.abs(f.qty),
            price: Number(f.price).toFixed(2),
            fee: '0.10',
            venue_time: barTime(f.bar),
            label: f.title,
          }))
        : [],
    };
  }

  function startRun(mandateId: string, body: any) {
    const m = mandate(mandateId);
    const number = 1042 + states.length;
    const wide = body?.fixture === 'wide-spread-session';
    const reason = wide ? 'Spread exceeds the 15 bp ceiling.' : gate(m);
    const run = {
      ...clone(seedRun),
      run_id: uuid(++ids),
      display_id: 'R-' + number,
      mandate_id: m.mandate_id,
      mandate_revision: m.revision,
      mandate_name: m.name,
      mandate_authority: m.authority,
      status: reason ? 'Abstained' : 'Researching',
      variant: body?.variant ?? 'full_team',
      fixture: body?.fixture ?? 'earnings-session',
      created_at: new Date().toISOString(),
      decision_id: null,
      reason: reason || null,
      shares_held: 0,
      profile_pins: profiles.map((p) => ({
        ...seedRun.profile_pins[p.index],
        revision: p.published.rev,
        model: p.published.model,
        provider_id: p.published.provider,
        digest: p.published.digest,
      })),
    };
    const s: RunState = { run, bar: reason ? 6 : 0, events: [], speed: 1, paused: false, decisions: [], canceled: new Set(), elapsed: 0 };
    states.unshift(s);
    if (reason) {
      TAPE.slice(0, 2).forEach((e) => append(s, e));
      append(s, [6, 2, 'Gate', 'Entry blocked', reason, 0, '0']);
    }
    log(run.created_at, 'Research', `${run.display_id} · ${run.status}`);
    return run;
  }

  function snapshot(s: RunState) {
    // `events_tape` / `$events_rule` are notation of the example file; the contract field is `events`
    const { events_tape: _tape, $events_rule: _rule, ...base } = data.getRunSnapshot;
    const decisionNow = s.decisions.at(-1) ?? null;
    return {
      ...clone(base),
      run: s.run,
      clock: runClock(s),
      bars,
      events: s.events,
      role_states: base.role_states.map((r: any, i: number) => {
        const seen = s.events.some((e) => e.display.role >= i && e.display.role < 7) || s.bar >= 10;
        const phase =
          s.run.status === 'Abstained' ? 'Skipped' : i < 7 ? (seen ? 'Complete' : 'Queued') : s.run.status === 'Closed' ? 'Complete' : i === 7 && ACTIVE.includes(s.run.status) ? 'Monitoring' : 'Waiting';
        const pin = s.run.profile_pins[i];
        return { ...r, phase, swimlane_state: phase.toLowerCase(), model: pin.model, profile_revision: pin.revision };
      }),
      last_seq: s.events.length,
      decision: decisionNow,
      waiting_for: pendingDecision(s) ? 'Your approval' : TERMINAL.includes(s.run.status) ? null : 'The next bar',
    };
  }

  function profile(id: string) {
    const p = profiles.find((x) => x.profile_id === id) as any;
    if (!p) throw new Failure(404, 'NOT_FOUND', 'Profile not found.');
    return p;
  }
  const provider = (id: string) => {
    const p = providers.find((x) => x.id === id);
    if (!p) throw new Failure(404, 'NOT_FOUND', 'Provider not found.');
    return p;
  };
  const providerFrom = (body: any, id: string) => {
    const method: string = body.credential ?? body.method ?? 'fixture';
    return {
      id,
      name: body.name,
      type: body.type,
      endpoint: body.endpoint,
      models: body.models,
      credential: method,
      credential_label:
        method === 'fixture' ? 'Built-in fixture' : method === 'none' ? 'None' : method === 'session' ? 'Session key loaded' : 'Vault reference',
      verified: false,
      assigned_roles: profiles.filter((p) => p.published.provider === id).length,
    };
  };

  const performance = () => {
    const n = closedCount();
    const totals = { gross: money(n * 27.8), other: money(n * 0.16), net: money(n * 26.4) };
    return {
      ...data.getPerformance,
      closed_trades: n,
      gross_realized: totals.gross,
      broker_fees: money(n * 0.4),
      model_charges: money(n * 0.84),
      other_costs: totals.other,
      net_contribution: totals.net,
      by_strategy: [{ strategy_label: 'Event continuation v3', closed_trades: n, gross: totals.gross, other_costs: totals.other, net: totals.net }],
    };
  };

  function evaluate(body: any) {
    const wide = body.dataset === 'Wide-spread session';
    const variants = [
      ['baseline', 'Baseline', '27.24', '0.00'],
      ['news_analyst', 'News analyst', '27.08', '0.16'],
      ['full_team', 'Full team', '26.40', '0.84'],
    ].map(([variant, label, net, cost]) => ({
      variant,
      label,
      net_result: wide ? '0.00' : net,
      trade_count: wide ? 0 : 1,
      model_cost: wide ? '0.00' : cost,
    }));
    const e = { evaluation_id: uuid(++ids), dataset: body.dataset, capital: body.capital, status: 'complete', created_at: NOW, variants };
    evaluations.unshift(e);
    log(NOW, 'Research', 'Completed fixture comparison · ' + body.dataset);
    return e;
  }

  type Handler = (p: Record<string, string>, body: any, headers: Record<string, string>) => unknown;

  const revise = (m: any, headers: Record<string, string>) => {
    if (headers['if-match'] !== `"${m.revision}"`)
      throw new Failure(412, 'PRECONDITION_FAILED', 'This mandate changed. Reload and try again.');
    return m;
  };

  /** the Vector-era operations only: the Ennead ones answer 404 here */
  const handlers: Partial<Record<OperationId, Handler>> = {
    disableProvider: (p, body) =>
      Object.assign(provider(p.providerId!), { disabled_at: NOW, disabled_reason: body.reason }),
    enableProvider: (p) => Object.assign(provider(p.providerId!), { disabled_at: null, disabled_reason: null }),
    // the mock's checks are synchronous, so none is ever queued
    getModelCheck: () => {
      throw new Failure(404, 'NOT_FOUND', 'Model check not found.');
    },
    // Ennead_8 reads (A §7): stubs, the Vector-era screens never call them
    getAttention: (p) => ({ account_id: p.accountId, environment: 'paper', watermark: 0, items: [] }),
    getRunEvidence: (p) => ({ run_id: p.runId, run_source: 'fixture', as_of_bar: 0, independent_events: 0, cards: [] }),
    getPlanOptions: () => {
      throw new Failure(404, 'NOT_FOUND', 'Decision not found.');
    },
    listAccountBreaks: () => ({ items: [] }),
    setBreakDisposition: () => {
      throw new Failure(404, 'NOT_FOUND', 'Break not found.');
    },
    getHealth: () => ({ status: 'ok', ready: true, schema_version: 1 }),
    completeSetup: () => ({ ok: true }),
    logout: () => undefined,
    getMe: () => data.getMe,
    getPreferences: () => preferences,
    putPreferences: (_, body) => {
      preferences = clone(body);
      log(new Date().toISOString(), 'Workspace', 'Workspace preferences updated');
      return preferences;
    },
    listActivity: () => ({ items: activity, next_cursor: null }),
    exportActivity: () => activity,
    getAccountSummary: summary,
    getEquityHistory: (p) => equityHistory(p.range as '1W'),
    listMandates: () => ({ items: mandates.map(allocated) }),
    getMandate: (p) => allocated(mandate(p.mandateId!)),
    createMandate: (p, body) => {
      const m = {
        ...clone(mandates[0]),
        ...body,
        mandate_id: uuid(++ids),
        account_id: p.accountId,
        revision: 1,
        active_revision: null,
        status: 'draft',
        paused: false,
        policy_digest: digest(++ids),
        strategy_version_ids: [],
      };
      mandates.push(m);
      return allocated(m);
    },
    patchMandate: (p, body, headers) => {
      const m = revise(mandate(p.mandateId!), headers);
      const { reason: _, ...input } = body;
      Object.assign(m, input, { revision: m.revision + 1, status: 'draft', policy_digest: digest(++ids) });
      return allocated(m);
    },
    activateMandate: (p, _, headers) => {
      const m = revise(mandate(p.mandateId!), headers);
      Object.assign(m, { status: 'active', active_revision: m.revision });
      log(new Date().toISOString(), 'Risk', m.name + ' · Mandate saved');
      return allocated(m);
    },
    setMandatePaused: (p, body) => {
      const m = mandate(p.mandateId!);
      m.paused = body.paused;
      log(new Date().toISOString(), 'Risk', m.name + ' · ' + (m.paused ? 'Paused new entries' : 'Resumed entries'));
      return allocated(m);
    },
    resetLossLimits: (p, body) => {
      const m = mandate(p.mandateId!);
      log(new Date().toISOString(), 'Risk', m.name + ' · Loss limits reset');
      return { mandate_id: m.mandate_id, breakers: body.breakers, latched: [], reset_at: NOW, reset_by: uuid(++ids) };
    },
    startRun: (p, body) => startRun(p.mandateId!, body),
    listRuns: () => ({ items: states.map((s) => s.run), next_cursor: null }),
    getLatestOpportunities: () => data.getLatestOpportunities,
    getRunOpportunities: () => data.getLatestOpportunities,
    getRun: (p) => find(p.runId!).run,
    getRunSnapshot: (p) => snapshot(find(p.runId!)),
    streamRunEvents: (p) => {
      const s = find(p.runId!);
      return { items: s.events.filter((e) => e.seq > Number(p.after ?? 0)), last_seq: s.events.length };
    },
    controlRunClock: (p, body) => {
      const s = find(p.runId!);
      if (body.action === 'pause') s.paused = true;
      if (body.action === 'resume') s.paused = false;
      if (body.action === 'speed') s.speed = body.speed;
      if (body.action === 'advance') advance(s.bar + 1, s.run.run_id);
      hub.emit(s.run.run_id, 'clock', runClock(s));
      return runClock(s);
    },
    getRunReceipt: (p) => receipt(find(p.runId!)),
    exportRunReceipt: (p) => {
      const s = find(p.runId!);
      return {
        ...receipt(s),
        mode: 'paper',
        status: s.run.status,
        traces: s.events.map(({ display: d }) => ({
          minute_et: clockAt(d.bar),
          actor: d.role < 0 ? 'Paper gateway' : profiles[d.role]!.name,
          event: d.title,
          summary: d.detail,
          shares: d.qty,
          price: d.qty ? Number(d.price) : null,
        })),
        strategy: 'Event continuation v3',
      };
    },
    getTradeReceipt: (p) => {
      const s = states.find((x) => x.run.run_id === p.tradeId || x.run.status === 'Closed');
      if (!s) throw new Failure(404, 'NOT_FOUND', 'Trade not found.');
      return receipt(s);
    },
    getDecision: (p) => decision(p.decisionId!).d,
    approveDecision: (p) => approve(p.decisionId!),
    declineDecision: (p) => decline(p.decisionId!),
    requoteDecision: (p) => {
      const { s, d } = decision(p.decisionId!);
      if (!['pending_approval', 'expired'].includes(d.status))
        throw new Failure(409, 'CONFLICT', 'This proposal cannot be requoted.');
      openDecision(s);
      const next = s.decisions.at(-1);
      next.status = 'pending_approval';
      d.status = 'superseded';
      d.superseded_by = next.decision_id;
      publish(s);
      return next;
    },
    pauseAccount: (p, body) => {
      requireReason(body);
      account.paused = true;
      return { account_id: p.accountId, paused: true, pause_epoch: ++account.pause_epoch, in_flight: 0 };
    },
    resumeAccount: (p, body) => {
      requireReason(body);
      account.paused = false;
      return { account_id: p.accountId, paused: false, pause_epoch: ++account.pause_epoch, in_flight: 0 };
    },
    listOrders: orders,
    cancelOrder: (p) => {
      const s = states.find((x) => orderSummary(x).intent_id === p.intentId);
      if (!s || !orderSummary(s).cancelable) throw new Failure(409, 'CONFLICT', 'This order cannot be cancelled.');
      s.canceled.add(p.intentId!);
      return orderSummary(s);
    },
    previewFlatten: (p) => ({
      plan_digest: digest(summary().watermark),
      account_id: p.accountId,
      lines: states
        .filter((s) => ACTIVE.includes(s.run.status) && holdings(s).shares > 0)
        .map((s) => ({ instrument_id: 'SYN:KITE', sell_qty: holdings(s).shares, held_qty: holdings(s).shares, mandate_id: s.run.mandate_id })),
      cancels: states.map(orderSummary).filter((o) => o.cancelable).map((o) => o.intent_id),
      blocked_reasons: [],
      status: null,
    }),
    executeFlatten: (p, body) => ({ ...(handlers.previewFlatten!(p, undefined, {}) as object), plan_digest: body.plan_digest }),
    listReceipts: () => ({
      items: states
        .filter((s) => TERMINAL.includes(s.run.status))
        .map((s) => {
          const trade = s.run.status === 'Closed';
          return {
            run_id: s.run.run_id,
            display_id: s.run.display_id,
            status: s.run.status,
            broker_cash_change: trade ? '27.40' : null,
            net_contribution: trade ? '26.40' : null,
            receipt_status: 'final',
            trade_id: trade ? s.run.run_id : null,
          };
        }),
    }),
    getPerformance: performance,
    listStrategyVersions: () => data.listStrategyVersions,
    getStrategyVersion: (p) => data.listStrategyVersions.items.find((v: any) => v.strategy_version_id === p.strategyVersionId),
    startEvaluation: (_, body) => evaluate(body),
    listEvaluations: () => ({ items: evaluations }),
    getEvaluation: (p) => evaluations.find((e) => e.evaluation_id === p.evaluationId),
    listProviders: () => ({ items: providers }),
    createProvider: (_, body) => {
      const p = providerFrom(body, uuid(++ids));
      providers.push(p);
      log(new Date().toISOString(), 'Provider', p.name + ' · Connection saved');
      return p;
    },
    updateProvider: (p, body) => {
      const next = providerFrom(body, p.providerId!);
      Object.assign(provider(p.providerId!), next);
      log(new Date().toISOString(), 'Provider', next.name + ' · Connection saved');
      return next;
    },
    probeProvider: (p) => {
      const found = provider(p.providerId!);
      found.verified = true;
      log(new Date().toISOString(), 'Provider', found.name + ' · Passed offline configuration check');
      return found;
    },
    getModelCapabilities: (p) => {
      const type = provider(p.providerId!).type as string;
      const kind =
        ({ Anthropic: 'adaptive', Google: 'tokens', Ollama: 'toggle', Custom: 'none' } as Record<string, string>)[type] ?? 'effort';
      const label = { effort: 'Reasoning effort', adaptive: 'Adaptive thinking effort', tokens: 'Thinking budget · tokens', toggle: 'Thinking mode', none: 'Reasoning control' }[kind];
      const values = { effort: ['default', 'low', 'medium', 'high'], adaptive: ['default', 'low', 'medium', 'high'], tokens: [], toggle: ['default', 'enabled', 'disabled'], none: ['default'] }[kind];
      return {
        ...data.getModelCapabilities.example_openai,
        provider_type: type.toLowerCase(),
        model: p.model,
        reasoning: {
          kind,
          label,
          allowed_values: values,
          range: kind === 'tokens' ? { min: 0, max: 32768 } : null,
          help: kind === 'none' ? 'No additional control in this fixture.' : null,
        },
      };
    },
    listModelProfiles: () => ({ items: profiles }),
    revokeModelProfile: (p) => {
      const found = profile(p.profileId!);
      found.published = { ...found.published, status: 'revoked' };
      return found;
    },
    saveProfileDraft: (p, body) => {
      const found = profile(p.profileId!);
      found.draft = { ...body, rev: found.published.rev, digest: digest(++ids) };
      found.draft_tested = false;
      log(new Date().toISOString(), 'Harness', found.name + ' · Saved draft');
      return found;
    },
    testProfileDraft: (p, body) => {
      const found = profile(p.profileId!);
      const { test_spend_limit: _, ...input } = body;
      found.draft = { ...input, rev: found.published.rev, digest: digest(++ids) };
      found.draft_tested = true;
      log(new Date().toISOString(), 'Harness', found.name + ' · Fixture validation passed');
      return {
        passed: true,
        draft_digest: found.draft.digest,
        checks: ['schema', 'route', 'tools', 'budget'].map((name) => ({ name, ok: true })),
        projected_max_cost: input.cap ?? '0.08',
        probe_cost: '0.00',
      };
    },
    publishProfile: (p, body) => {
      const found = profile(p.profileId!);
      if (!found.draft_tested || found.draft.digest !== body.draft_digest)
        throw new Failure(422, 'VALIDATION', 'Test this draft with a verified provider before publishing.');
      found.published = { ...found.draft, rev: found.published.rev + 1 };
      found.draft = null;
      found.draft_tested = false;
      log(new Date().toISOString(), 'Harness', `${found.name} · Published profile v${found.published.rev}`);
      return found;
    },
    listConnections: () => ({ items: connections }),
    saveConnectionDraft: (p, body) => {
      const c = connections.find((x) => x.connection_id === p.connectionId);
      if (!c) throw new Failure(404, 'NOT_FOUND', 'Connection not found.');
      Object.assign(c, { draft: body, status_label: 'Draft configured' });
      log(new Date().toISOString(), 'Broker', c.name + ' · Setup draft saved');
      return c;
    },
    activateConnection: (p) => {
      const c = connections.find((x) => x.connection_id === p.connectionId);
      if (!c) throw new Failure(404, 'NOT_FOUND', 'Connection not found.');
      log(new Date().toISOString(), 'Broker', c.name + ' · New orders route here');
      return {
        account_id: data.getAccountSummary.account_id,
        connection_id: c.connection_id,
        environment: 'paper',
        gateway: c.broker === 'alpaca' ? 'alpaca_paper' : 'simulator',
        changed: true,
      };
    },
    getConnectionCapabilities: () => ({
      broker: 'simulator',
      environment: 'paper',
      support_status: 'paper_tested',
      sides: ['buy', 'sell'],
      fractional_increment: null,
      time_in_force: ['day'],
      order_types: ['market', 'limit', 'stop'],
      preview: false,
      replace: false,
      native_stop: true,
      brackets_oco: false,
      reduce_only: true,
      idempotent_client_order_id: true,
      fill_stream: true,
      history_lookback_days: 30,
      rate_limit_per_minute: 200,
    }),
    testConnection: () => ({ ok: true, tested_at: NOW, checks: [{ name: 'configuration', ok: true }] }),
    getHealthReport: () => ({
      schema_version: 1,
      migrations_applied: true,
      fixtures: [],
      mode: 'paper',
      gateway: { kind: 'simulator', capabilities_ok: true, writer_epoch: 1 },
      time_skew_ms: 0,
      feed: { kind: 'fixture', healthy: true },
      stream_lag_ms: 0,
      model_routes: [],
      research_worker: { healthy: true },
      account_worker: { healthy: true },
      egress: { live: 'disabled', paper_broker: 'enabled' },
    }),
    reconcileAccount: (p) => ({
      account_id: p.accountId,
      balanced: true,
      cash_ledger: summary().cash,
      cash_account: summary().cash,
      unknown_submissions: 0,
      open_breaks: [],
      egress_enabled: account.egress_enabled,
      checked_at: NOW,
    }),
    setAccountEgress: (p, body) => {
      account.egress_enabled = Boolean(body?.enabled);
      return { account_id: p.accountId, ...account };
    },
  };

  const TICK = 100;
  const timer = options.autoPace
    ? setInterval(() => {
        for (const s of states) {
          if (s.paused || TERMINAL.includes(s.run.status) || pendingDecision(s)) continue;
          s.elapsed += TICK;
          if (s.elapsed < 1800 / s.speed) continue;
          s.elapsed = 0;
          advance(s.bar + 1, s.run.run_id);
        }
      }, TICK)
    : undefined;

  return {
    seedRunId: seedRun.run_id as string,
    EventSource: hub.EventSource,
    advance,
    approveSeed,
    finishRun,
    handles: (op: OperationId) => op in handlers,
    // responses are copies: callers never share the mock's state
    handle(op: OperationId, params: Record<string, string>, body: unknown, headers: Record<string, string>) {
      const handler = handlers[op];
      if (!handler) throw new Failure(404, 'NOT_FOUND', 'The legacy mock does not serve ' + op);
      const result = handler(params, body, headers);
      return result === undefined ? undefined : clone(result);
    },
    dispose() {
      clearInterval(timer);
      hub.closeAll();
    },
  };
}
