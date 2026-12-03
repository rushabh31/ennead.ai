/** Book data (per account): mandates, orders, receipts, performance, safety guards. */
import { Failure, requireReason } from '../failure';
import { GUARD_KEYS } from '../fixture';
import { divRound, fmt, fmtOrNull, toCents } from '../money';
import { digest, uuid } from '../seed';
import { ACCOUNT_ID, ACTIVE, TERMINAL, barTime, clockAt, type Env, type Handler, type MandateRec, type RunRec, type World } from '../world';

const intentOf = (r: RunRec) => uuid(20000 + Number(r.id.slice(2)));
const LIMIT_MESSAGE = 'Check the limits: planned loss must fit the stress and daily ceilings, and stress must fit capital.';

/** `MandatePolicy` with every default of the contract: the server sends the effective policy, not what was set */
export const DEFAULT_POLICY = {
  settlement_currency: 'USD', fee_buffer: '1.00', max_active_positions: 1, allowed_symbols: ['KITE', 'ORLN', 'VLTA', 'MRDN'], stop_type: 'native_stop',
  trigger_reference: 'last_trade', protective_limit_offset: '0.00', trailing_distance: '0.00', max_gross_exposure: '2050.00',
  max_issuer_concentration_pct: '100', overnight_exposure: false, leverage_cap: '1', drawdown_limit: '200.00', consecutive_loss_cooldown: 3,
  max_spread_bp: '15', max_participation_pct: '5', max_slippage_bp: '20', max_quote_age_ms: 5000, trading_window: { start_et: '09:35', end_et: '15:45' },
  allowed_order_types: ['limit', 'stop', 'market'], max_orders_per_day: 10, per_call_model_cap: '0.40', per_run_model_cap: '1.00',
  authority_expires_at: null, loss_reset: 'session',
};

export function book(w: World): Record<string, Handler> {
  const reservedBy = (r: RunRec) => (r.status === 'Accepted' ? 200300 : r.status === 'Partial fill' ? 120290 : 0);

  function mandateView(m: MandateRec) {
    const reserved = w.runsOf(m.env).filter((r) => r.mandateId === m.id).reduce((n, r) => n + reservedBy(r), 0);
    return {
      mandate_id: m.id, account_id: ACCOUNT_ID[m.env], environment: m.env, name: m.name, capital: fmt(m.capital), planned_loss: fmt(m.loss),
      stress_limit: fmt(m.stress), daily_loss: fmt(m.dayLoss), daily_model_budget: fmt(m.budget), strategy: m.strategy, authority: m.authority,
      revision: m.revision, active_revision: m.activeRevision, status: m.status, paused: m.paused, strategy_version_ids: w.versionsOf(m),
      // A §4.1: the fixtures the mandate's pins can run (the new-run dialog maps "Earnings session" to the t2 fixture when listed)
      runnable_fixtures: w.runnableFixtures(m),
      policy_digest: digest(m.revision + 300), policy: { ...DEFAULT_POLICY, overnight_exposure: Boolean(m.overnight) },
      allocation: { available: fmt(m.capital - reserved), reserved: fmt(reserved) },
      exploration: { enabled: Boolean(m.exploration), entries_used: 0, entries_limit: 20, notional_cap: '200.00' },
      preview: {
        freeze_event: `New entries freeze when realized plus marked loss for the session reaches $${fmt(m.dayLoss)} or the account is paused.`,
        reset: 'Loss limits reset at 16:00 ET.',
        can_exceed_planned_loss: `A gap through the $49.50 stop can fill below it; the modeled gap scenario loses $46.60 (your limit $${fmt(m.stress)}).`,
      },
    };
  }

  /** Cross-field rule shared with the live limits (`MandateInput`): planned loss <= stress, planned loss <= daily, stress <= capital. */
  function validate(input: any) {
    const violations: { field: string; message: string }[] = [];
    let c: Record<string, number> = {};
    try {
      c = { capital: toCents(input.capital), loss: toCents(input.planned_loss), stress: toCents(input.stress_limit), dayLoss: toCents(input.daily_loss), budget: toCents(input.daily_model_budget ?? '3.00') };
    } catch {
      throw new Failure(422, 'VALIDATION', 'Amounts must be decimal strings with at most two decimals.');
    }
    if (!String(input.name ?? '').trim()) violations.push({ field: 'name', message: 'Enter a mandate name.' });
    for (const [k, f] of [['capital', 'capital'], ['loss', 'planned_loss'], ['stress', 'stress_limit'], ['dayLoss', 'daily_loss'], ['budget', 'daily_model_budget']] as const)
      if ((c[k] ?? 0) <= 0) violations.push({ field: f, message: 'Must be greater than zero.' });
    if (c.loss! > c.stress! || c.loss! > c.dayLoss!) violations.push({ field: 'planned_loss', message: 'Planned loss must fit the stress and daily ceilings.' });
    if (c.stress! > c.capital!) violations.push({ field: 'stress_limit', message: 'Stress limit must fit the capital allocation.' });
    if (violations.length) throw new Failure(422, 'VALIDATION', LIMIT_MESSAGE, { violations });
    return c as { capital: number; loss: number; stress: number; dayLoss: number; budget: number };
  }
  const apply = (m: MandateRec, input: any) => {
    const c = validate(input);
    // SW2 (desk-api mandates.rs `overnight_input`): a live mandate never holds overnight; paper keeps the person's value
    const overnight = input.policy ? Boolean(input.policy.overnight_exposure) : Boolean(m.overnight);
    if (overnight && m.env !== 'paper') throw new Failure(403, 'FORBIDDEN', 'Overnight holds run only on a paper account.', { gate: 'OVERNIGHT_NOT_PAPER' });
    m.overnight = overnight;
    Object.assign(m, {
      name: String(input.name).trim(), capital: c.capital, loss: c.loss, stress: c.stress, dayLoss: c.dayLoss, budget: c.budget,
      strategy: input.strategy ?? m.strategy, authority: input.authority ?? m.authority,
    });
  };
  const revise = (m: MandateRec, headers: Record<string, string>) => {
    if (headers['if-match'] !== `"${m.revision}"`) throw new Failure(412, 'PRECONDITION_FAILED', 'This mandate changed. Reload and try again.');
    return m;
  };

  function avgBuy(r: RunRec): number | null {
    const buys = w.holdings(r).fills.filter((f) => f.qty > 0);
    const q = buys.reduce((n, f) => n + f.qty, 0);
    return q ? divRound(buys.reduce((n, f) => n + f.qty * toCents(f.price), 0), q) : null;
  }
  function orderSummary(r: RunRec) {
    const h = w.holdings(r);
    const bought = h.fills.filter((f) => f.qty > 0).reduce((n, f) => n + f.qty, 0);
    const working = r.status === 'Accepted' || r.status === 'Partial fill';
    return {
      intent_id: intentOf(r), kind: 'entry', side: 'buy', order_type: 'limit', quantity: 40, filled_qty: bought, leaves_qty: working ? 40 - bought : 0,
      state: r.cancelled ? 'canceled' : !working ? 'filled' : bought ? 'partially_filled' : 'acknowledged', limit_price: '50.05', stop_price: null,
      broker_order_id: (r.env === 'live' ? 'LIVE-' : 'SIM-') + r.id, gateway: r.env === 'live' ? 'Alpaca live' : 'Local simulator',
      cancelable: r.status === 'Accepted', cancel_disposition: null,
    };
  }
  function orders(env: Env) {
    return {
      items: w.runsOf(env)
        .filter((r) => ACTIVE.includes(r.status) || r.status === 'Closed')
        .map((r) => {
          const h = w.holdings(r);
          const unprotected = r.status === 'Partial fill';
          const reserved = reservedBy(r);
          return {
            run_id: r.uuid, display_id: r.id, instrument: 'KITE', status: r.status, shares_held: h.shares, orders: [orderSummary(r)],
            protection: { confirmed_qty: unprotected ? 0 : h.shares, desired_qty: h.shares, uncovered_qty: unprotected ? h.shares : 0, last_confirmed_at: null },
            reservation: { reserved: reserved ? '2003.00' : '0.00', remaining: fmt(reserved), state: reserved ? 'held' : 'released' },
            unknown_submissions: 0, avg_entry_price: fmtOrNull(avgBuy(r)), mark_price: fmt(w.closeAt(r.bar)), market_pnl: fmtOrNull(w.markPnl(r, r.bar)),
          };
        }),
      account: { ...w.accounts[env] }, broker_read_at: null, open_breaks: 0,
    };
  }

  /** a provisional receipt does not yet carry the allocated model and other costs (the pending invoice) */
  const netOf = (r: RunRec, x: ReturnType<World['receiptOf']>) => (r.receiptPending ? x.net + (r.source === 'market' ? 0 : 12) + x.other : x.net);

  function receipt(r: RunRec) {
    if (!TERMINAL.includes(r.status)) throw new Failure(404, 'NOT_FOUND', 'No receipt yet.');
    const trade = r.status === 'Closed';
    const x = w.receiptOf(r);
    const zero = '0.00';
    return {
      schema_version: 1, receipt_kind: trade ? 'trade' : r.status === 'Declined' ? 'declined' : 'abstained', run_id: r.uuid, display_id: r.id, decision_id: r.decisionId,
      revision: r.receiptRevision ?? 1, status: r.receiptPending ? 'provisional' : 'final', environment: r.env, currency: 'USD', strategy_version: w.strategyOf(r).id,
      simulation_label:
        r.source === 'market'
          ? r.env === 'live'
            ? trade ? 'Live receipt · Alpaca live execution · Real money' : 'Live receipt · No order was submitted'
            : 'Paper receipt · Alpaca paper execution · Real market data'
          : r.env === 'live' ? 'Live receipt · Broker execution (simulated by the mock server)' : 'Paper receipt · Simulated execution (local simulator, seeded fill schedule earnings-session-v1)',
      execution_source: trade ? (r.env === 'live' ? 'alpaca_live' : r.source === 'market' ? 'alpaca_paper' : 'simulation') : 'none', evidence_at_decision: ['release-v1'],
      unique_executions: trade ? x.fills.length : 0, open_quantity: 0, entry_reservation: trade ? '2003.00' : zero,
      entry_basis: trade ? fmt(x.basis) : zero, exit_proceeds: trade ? fmt(x.proceeds) : zero, gross_realized: trade ? fmt(x.gross) : zero,
      broker_fees: trade ? fmt(x.fees) : zero, opening_broker_cash: '2050.00', broker_cash_after_fills: fmt(205000 + (trade ? x.cash : 0)),
      broker_cash_change: trade ? fmt(x.cash) : zero,
      ...(r.source === 'market'
        ? { llm_total: '0.84', llm_direct: '0.84', allocation_note: 'Market runs carry their direct model cost only; no shared allocation pools exist outside fixture sessions.' }
        : { llm_total: '0.84', llm_direct: '0.72', llm_allocated: '0.12', other_allocated: '0.16' }),
      net_contribution: trade ? fmt(netOf(r, x)) : zero, average_entry_price: trade ? fmtOrNull(x.avg) : null,
      ...(trade ? {} : { reason: r.reason }),
      fills: trade
        ? x.fills.map((f, i) => ({
            execution_id: (f.qty > 0 ? 'E' : 'X') + (f.qty > 0 ? x.fills.slice(0, i + 1).filter((g) => g.qty > 0).length : x.fills.slice(0, i + 1).filter((g) => g.qty < 0).length),
            side: f.qty > 0 ? 'buy' : 'sell', quantity: Math.abs(f.qty), price: f.price, fee: '0.10', venue_time: barTime(f.bar), label: f.qty > 0 ? 'Buy' : 'Sell',
          }))
        : [],
    };
  }

  function performance(env: Env) {
    const e = w.economics(env);
    const n = e.closedN;
    // the label of the book's closed trades (one strategy in the mock); the world's version before any closed trade
    const closed = w.runsOf(env).find((r) => r.status === 'Closed');
    const closedLabel = closed ? w.strategyOf(closed).label : w.fixture === 'earnings-session-t2' ? 'Event continuation v5' : 'Event continuation v3';
    return {
      currency: 'USD', closed_trades: n, gross_realized: fmt(e.gross), broker_fees: fmt(e.fees), model_charges: fmt(n * 84), other_costs: fmt(n * 16),
      net_contribution: fmt(e.net), unallocated_research: '0.00', pending_cost_attempts: 0,
      by_strategy: [{
        strategy_label: closedLabel, closed_trades: n, gross: fmt(e.gross), broker_fees: fmt(e.fees), model_and_other: fmt(n * 100),
        other_costs: fmt(n * 16), net: fmt(e.net),
      }],
    };
  }

  const guardsView = (env: Env) => ({ ...w.guards[env] });
  const pause = (p: Record<string, string>, paused: boolean, body: any) => {
    // desk-api: `{reason: string}` with minLength 1 and no other field (deny_unknown_fields), else 422
    requireReason(body);
    const env = w.envOfAccount(p.accountId!);
    w.accounts[env].paused = paused;
    // desk-api (crates/storage orders.rs): "<book> · Paused all new entries by <name>: <reason>"
    w.log('Risk', `${w.envLabel(env)} · ${paused ? 'Paused all new entries' : 'Resumed entries'} by ${w.actor()}: ${body.reason}`);
    return { account_id: p.accountId, paused, pause_epoch: ++w.accounts[env].pause_epoch, in_flight: 0 };
  };

  return {
    listMandates: (p) => ({ items: w.mandates.filter((m) => m.env === w.envOfAccount(p.accountId!)).map(mandateView) }),
    getMandate: (p) => mandateView(w.mandate(p.mandateId!)),
    createMandate: (p, body) => {
      const env = w.envOfAccount(p.accountId!);
      const m: MandateRec = {
        id: uuid(w.ids()), env, name: '', capital: 0, loss: 0, stress: 0, dayLoss: 0, budget: 0, strategy: 'Event continuation', authority: 'review',
        paused: false, revision: 1, activeRevision: null, status: 'draft',
      };
      apply(m, body);
      w.mandates.push(m);
      // desk-api (crates/storage mandates.rs `create`): "<name> · Mandate created by <actor>"
      w.log('Risk', `${m.name} · Mandate created by ${w.actor()}`);
      return mandateView(m);
    },
    patchMandate: (p, body, headers) => {
      const m = revise(w.mandate(p.mandateId!), headers);
      const { reason: _reason, ...input } = body;
      const terms = () => JSON.stringify([m.name, m.capital, m.loss, m.stress, m.dayLoss, m.budget, m.strategy, m.authority]);
      const before = terms();
      apply(m, { ...mandateView(m), ...input });
      // desk-api (crates/storage mandates.rs `patch`): an edit that changes the terms writes "<name> · Mandate edited by
      // <actor>"; one that changes nothing writes no row. The authority is one of the terms (the Desk's authority toggle).
      if (terms() !== before) w.log('Risk', `${m.name} · Mandate edited by ${w.actor()}`);
      // an edited mandate pins the current version of its strategy (A §4.1: adoption only through an edit)
      Object.assign(m, { revision: m.revision + 1, status: 'draft', versions: undefined });
      return mandateView(m);
    },
    activateMandate: (p, _body, headers) => {
      const m = revise(w.mandate(p.mandateId!), headers);
      {
        const locked = m.env === 'live' ? w.liveCheck() : null;
        if (locked) throw new Failure(403, 'LIVE_DISABLED', locked.message);
      }
      Object.assign(m, { status: 'active', activeRevision: m.revision });
      w.log('Risk', m.name + ' · Mandate saved');
      return mandateView(m);
    },
    setMandatePaused: (p, body) => {
      const m = w.mandate(p.mandateId!);
      m.paused = Boolean(body.paused);
      w.log('Risk', m.name + ' · ' + (m.paused ? 'Paused new entries' : 'Resumed entries'));
      return mandateView(m);
    },
    // finding edge 7 (desk-api `set_exploration`): paper only (403 on live), typed confirmation to turn it on
    setMandateExploration: (p, body) => {
      const m = w.mandate(p.mandateId!);
      if (body.enabled && m.env !== 'paper')
        throw new Failure(403, 'FORBIDDEN', 'Exploration runs only on a paper account, within its limits.');
      if (body.enabled && body.confirmation !== 'EXPLORE PAPER') throw new Failure(422, 'VALIDATION', 'Type EXPLORE PAPER to turn exploration on.');
      if (Boolean(m.exploration) !== Boolean(body.enabled)) {
        m.exploration = Boolean(body.enabled);
        w.log('Risk', m.name + ' · ' + (m.exploration ? 'Exploration on' : 'Exploration off'));
      }
      return mandateView(m);
    },
    resetLossLimits: (p, body) => {
      const m = w.mandate(p.mandateId!);
      {
        const locked = m.env === 'live' ? w.liveCheck() : null;
        if (locked) throw new Failure(403, 'LIVE_DISABLED', locked.message);
      }
      w.log('Risk', m.name + ' · Loss limits reset');
      return { mandate_id: m.id, breakers: body.breakers, latched: [], reset_at: w.now(), reset_by: uuid(3) };
    },
    pauseAccount: (p, body) => pause(p, true, body),
    resumeAccount: (p, body) => pause(p, false, body),
    listOrders: (p) => orders(w.envOfAccount(p.accountId!)),
    cancelOrder: (p) => {
      const r = w.runs.find((x) => intentOf(x) === p.intentId);
      if (!r || r.status !== 'Accepted') throw new Failure(409, 'CONFLICT', 'This order cannot be cancelled.');
      const open = orderSummary(r).leaves_qty;
      w.cancelWorking(r, `${r.id} · Working order cancel requested by ${w.actor()} (entry order, ${open} shares open)`);
      return orderSummary(r);
    },
    cancelWorkingOrders: (p) => {
      const env = w.envOfAccount(p.accountId!);
      const working = w.runsOf(env).filter((r) => r.status === 'Accepted');
      const canceled = working.map((r) => ({ ...orderSummary(r), state: 'cancel_pending', cancelable: false }));
      working.forEach((r) => w.cancelWorking(r));
      return { account_id: p.accountId, canceled, skipped: [] };
    },
    listReceipts: (p) => ({
      items: w.runsOf(w.envOfAccount(p.accountId!)).filter((r) => TERMINAL.includes(r.status)).map((r) => {
        const trade = r.status === 'Closed';
        const x = w.receiptOf(r);
        return {
          run_id: r.uuid, display_id: r.id, status: r.status, broker_cash_change: trade ? fmt(x.cash) : null,
          net_contribution: trade ? fmt(netOf(r, x)) : null,
          receipt_status: r.receiptPending ? 'provisional' : 'final', trade_id: trade ? r.uuid : null,
        };
      }),
    }),
    getRunReceipt: (p) => receipt(w.findIn(p.runId!, p.environment)),
    exportRunReceipt: (p) => {
      const r = w.findIn(p.runId!, p.environment);
      return {
        ...receipt(r), mode: r.env, status: r.status, strategy: w.strategyOf(r).label,
        traces: r.rows.map((d) => ({
          minute_et: clockAt(d.bar), actor: d.role === -2 ? 'You' : d.role < 0 ? (r.env === 'live' ? 'Broker gateway' : 'Paper gateway') : ROLE(d.role),
          kind: d.kind, event: d.title, summary: d.detail, shares: d.qty, price: d.qty ? d.price : null,
        })),
        profile_revisions: r.pins.map((pin) => ({ role: pin.role, revision: pin.revision, model: pin.model })),
      };
    },
    getTradeReceipt: (p) => {
      const r = w.runs.find((x) => x.uuid === p.tradeId && x.status === 'Closed');
      if (!r || (p.environment && p.environment !== r.env)) throw new Failure(404, 'NOT_FOUND', 'Trade not found.');
      return receipt(r);
    },
    getPerformance: (p) => performance(w.envOfAccount(p.accountId!)),
    getAccountGuards: (p) => guardsView(w.envOfAccount(p.accountId!)),
    putAccountGuards: (p, body) => {
      const env = w.envOfAccount(p.accountId!);
      const violations: { field: string; message: string }[] = [];
      for (const k of GUARD_KEYS) {
        if (typeof body?.[k] !== 'boolean') violations.push({ field: k, message: 'Must be true or false.' });
        else if (env === 'live' && !body[k] && w.protectedGuards.includes(k))
          violations.push({ field: k, message: 'This guard cannot be switched off in the live book.' });
      }
      if (violations.length) throw new Failure(422, 'VALIDATION', violations[0]!.message, { violations });
      const before = { ...w.guards[env] };
      for (const k of GUARD_KEYS) w.guards[env][k] = body[k];
      const flipped = GUARD_KEYS.filter((k) => before[k] !== body[k]);
      if (flipped.length) w.log('Risk', `${w.envLabel(env)} · Automatic guards changed: ${flipped.join(', ')}`);
      return guardsView(env);
    },
  };
}

const ROLE = (i: number) =>
  ['Coordinator', 'News analyst', 'Technical analyst', 'Quant researcher', 'Strategy selector', 'Challenger', 'Portfolio planner', 'Position monitor', 'Outcome reviewer'][i]!;
