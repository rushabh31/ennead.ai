/** Agent Room data: runs, the room snapshot projection, decisions, flatten, the run clock. */
import { Failure } from '../failure';
import { rationaleSeqsOf, handoffsOf, riskNowOf, thoughtsOf } from '../crew';
import { OPEN0_CENTS, ROLE_COST, ROLE_TOKENS, ROLE_NAMES, RUNNER_UP_NOTE, T2_FIXTURE } from '../fixture';
import { divRound, fmt, fmtOrNull, pctStr, toCents } from '../money';
import { clone, digest, uuid } from '../seed';
import { ACCOUNT_ID, ACTIVE, MARKET_OFFSET, TERMINAL, barTime, type Handler, type RunRec, type World } from '../world';

export function room(w: World): Record<string, Handler> {
  // ---- decision ----------------------------------------------------------------------------------------------
  function decisionView(r: RunRec) {
    if (r.bar < 10 || r.status === 'Abstained') return null;
    const m = w.mandate(r.mandateId);
    const pending = w.isPending(r);
    const g = pending ? w.gate(m, r) : null;
    const status = r.answer === 'decline' || r.status === 'Declined' ? 'declined' : r.auto ? 'auto_authorized' : r.answer === 'approve' ? 'approved' : 'pending_approval';
    const market = r.source === 'market';
    const symbol = market ? r.symbol! : 'KITE';
    // a fixture decision expires on the run clock (10:15 sim time); a Market decision 60 s of wall time after it waits
    const expires = market && r.expiresWall !== undefined ? new Date(r.expiresWall).toISOString().replace('.000', '') : barTime(15);
    const crew = w.crewOf(r);
    const eff = w.effectiveOf(r);
    const a = r.amendment;
    const fx = market ? 'earnings-session' : r.fixture || 'earnings-session';
    return {
      decision_id: r.decisionId, run_id: r.uuid, status, authority: r.auto ? 'mandate_authorized' : 'approval_required',
      proposal: {
        schema_version: 1, run_id: r.uuid, account_id: ACCOUNT_ID[r.env], environment: r.env, mandate_id: m.id, mandate_revision: r.mandateRevision,
        policy_digest: digest(50), instrument_id: market ? symbol : 'SYN:KITE', symbol, side: 'buy', order_type: 'limit', quantity: 40, limit_price: '50.05',
        stop_trigger: '49.50', fee_reserve: '1.00', cash_reservation: '2003.00', planned_loss: '24.80', stress_exit_price: '48.90', stress_loss: '46.60',
        expected_model_cost: '0.84', currency: 'USD', strategy_version: w.strategyOf(r).id, strategy_digest: digest(fx === T2_FIXTURE ? 53 : 51), snapshot_id: `snapshot:${fx}-v1:20261120T151000Z`,
        snapshot_digest: digest(52), score_bp: '18.00',
        runner_up: { strategy_version: 'range-breakout@2', instrument_id: 'SYN:ORLN', score_bp: '6.00' },
        evidence_refs: ['E-14@1'], decided_at: barTime(10), expires_at: expires,
        exit_policy: {
          protective_stop: { trigger: '49.50', order_type: 'stop', native_required: true },
          scale_out: { trigger_close_gte: '50.75', quantity: 25 },
          trailing_exit: { after_scale_out: true, trigger_close_lte: '50.60' },
          review_after_entry_bars: 2, time_stop_bar: 30,
          // the final target (A §4.1): after the scale-out, sell the rest on the first close at or above it
          ...(crew.crewT2 === null ? {} : { final_target: { trigger_close_gte: fmt(crew.crewT2) } }),
        },
        variant: 'full_team',
      },
      proposal_digest: w.proposalDigest(r),
      // decision expiry: sim time (10:15 on the run clock) for a fixture run, wall clock for a Market run
      expires_at: expires,
      gate_message: g ? g.message : null,
      review: {
        headline: `Buy 40 ${symbol} · Limit $50.05`, mandate_name: m.name, cash_reservation: '2003.00', planned_loss_allowance: fmt(m.loss),
        // after approval these follow the effective terms (equal to the proposal unless you changed the plan)
        stop_trigger: fmt(eff.stop), modeled_gap_loss: fmt(eff.stressLoss), expected_model_cost: '0.84',
      },
      amendment: a
        ? {
            stop_trigger: fmt(a.stop), target2: a.t2 === null ? null : fmt(a.t2), planned_loss: fmt(a.plannedLoss), stress_exit_price: fmt(a.stressExit),
            stress_loss: fmt(a.stressLoss), terms_digest: a.digest, amended_at: a.at,
          }
        : null,
      effective: {
        stop_trigger: fmt(eff.stop), target2: eff.t2 === null ? null : fmt(eff.t2), planned_loss: fmt(eff.plannedLoss), stress_exit_price: fmt(eff.stressExit),
        stress_loss: fmt(eff.stressLoss),
      },
    };
  }
  const decisionRun = (id: string) => {
    const r = w.runs.find((x) => x.decisionId === id && x.bar >= 10);
    if (!r) throw new Failure(404, 'NOT_FOUND', 'Decision not found.');
    return r;
  };
  const disposition = (r: RunRec, value: string, replayed: boolean) => ({
    decision_id: r.decisionId, disposition: value, run_status: r.status,
    intent_id: value === 'declined' ? null : uuid(20000 + Number(r.id.slice(2))), replayed,
  });

  // ---- room projection (contract: RunSnapshot crew/lanes/phases/votes/dissents/plan/quote/position/pnl_by_bar/spend_by_bar) --
  /**
   * The run's planned phases with `started` (start at or before the clock). A phase that has not started carries its
   * planned bars so the timeline can place its disabled button; the open phase has `end_bar: null`. End bars are exclusive.
   */
  function phases(r: RunRec) {
    const planned: [number, number, string][] =
      r.status === 'Abstained' ? [[0, 6, 'Research'], [6, 7, 'Blocked']] : [[0, 8, 'Research'], [8, 11, 'Decide']];
    if (r.status !== 'Abstained' && r.status !== 'Declined' && r.answer !== 'decline') {
      const ex = r.flat ? r.flat.bar : 22;
      if (ex > 11) planned.push([11, Math.min(14, ex), 'Enter']);
      if (ex > 14) planned.push([14, ex, 'Manage']);
      planned.push([ex, r.flat ? ex + 1 : 24, 'Exit']);
    }
    const terminal = TERMINAL.includes(r.status);
    // the planned phases still ahead have bars only once a proposal exists (the server places them from its exit policy)
    const proposed = r.bar >= 10 && r.status !== 'Abstained';
    return planned.map(([start_bar, end, name]) => {
      const started = start_bar <= r.bar;
      if (!started && !proposed) return { name, start_bar: null, end_bar: null, started };
      return { name, start_bar, end_bar: !started || end <= r.bar || terminal ? end : null, started };
    });
  }
  const quoteAt = (i: number) => {
    const change = w.closes[i]! - OPEN0_CENTS;
    return { last: fmt(w.closes[i]!), change: fmt(change), change_pct: pctStr(change, OPEN0_CENTS) };
  };
  const rowOf = (r: RunRec, title: string) => r.rows.find((x) => x.title === title);
  const has = (r: RunRec, title: string) => !!rowOf(r, title);
  const detailOf = (r: RunRec, title: string) => rowOf(r, title)?.detail as string;

  /** `plan` as it stands with the clock at bar `k`: the entry, the targets and the stop valued from the fills up to `k` */
  function planAt(r: RunRec, k: number) {
    const hk = w.holdings(r, k);
    const buys = hk.fills.filter((f) => f.qty > 0);
    const buyQty = buys.reduce((n, f) => n + f.qty, 0);
    const avg = buyQty ? divRound(buys.reduce((n, f) => n + f.qty * toCents(f.price), 0), buyQty) : null;
    const v2At = rowOf(r, 'Plan v2')?.bar as number | undefined;
    const v2 = v2At !== undefined && v2At <= k;
    const proposedAt = rowOf(r, 'Plan v1 proposed')!.bar as number;
    // entry: the limit before any fill, else the average fill; targets and the raised stop are valued against the
    // average entry once a fill exists, else against the fixture's expected entry (50.03)
    const entryPrice = avg === null ? 5005 : avg;
    const ref = avg === null ? 5003 : avg;
    const entryQty = buyQty || 40;
    const pnl = (qty: number, price: string) => fmt(qty * (toCents(price) - ref));
    const at = (from_bar: number, l: any) => ({ ...l, from_bar });
    // the effective terms: the proposal's, or the plan you approved with a changed stop or Target 2
    const eff = w.effectiveOf(r);
    const stop = fmt(eff.stop);
    // Target 2 (A §5.4): the final target of the run's exit policy on the remaining 15 shares; `hit_bar` (target2 only)
    // is the bar of the close that triggered it, null until then
    const x = w.t2Exit(r);
    const t2Row = rowOf(r, 'Target 2 reached');
    const hit = x && t2Row && t2Row.bar <= k ? (t2Row.bar as number) : null;
    const levels = [
      ...(eff.t2 === null ? [] : [at(proposedAt, { kind: 'target2', price: fmt(eff.t2), qty: 15, pnl: pnl(15, fmt(eff.t2)), hit_bar: hit })]),
      at(proposedAt, { kind: 'target1', price: '50.75', qty: 25, pnl: pnl(25, '50.75') }),
      at(proposedAt, { kind: 'entry', price: fmt(entryPrice), qty: entryQty, pnl: null }),
      ...(v2
        ? [at(v2At!, { kind: 'stop_raised', price: '50.60', qty: 15, pnl: pnl(15, '50.60') }), at(v2At!, { kind: 'old_stop', price: stop, qty: 40, pnl: null })]
        : [at(proposedAt, { kind: 'stop', price: stop, qty: 40, pnl: fmt(-eff.plannedLoss) })]),
    ].sort((a, b) => toCents(b.price) - toCents(a.price));
    return {
      revision: v2 ? 2 : 1,
      time_limit_bar: 30,
      time_limit_label: '10:30 ET',
      levels,
      revisions: [
        { revision: 1, bar: proposedAt, text: detailOf(r, 'Plan v1 proposed') },
        ...(v2 ? [{ revision: 2, bar: v2At!, text: 'stop raised to 50.60 so the last 15 shares cannot lose money.' }] : []),
      ],
      invalidations: [
        `A one-minute close is below ${v2 ? '50.60' : stop}`, 'The issuer corrects or withdraws the release',
        'The spread widens past 15 bp', 'It is still open at 10:30',
      ],
    };
  }

  function projection(r: RunRec) {
    const k = r.bar;
    const lanes = w.laneData(r);
    const h = w.holdings(r);
    const buys = h.fills.filter((f) => f.qty > 0);
    const buyQty = buys.reduce((n, f) => n + f.qty, 0);
    const avg = buyQty ? divRound(buys.reduce((n, f) => n + f.qty * toCents(f.price), 0), buyQty) : null;
    const open = (x: number) => (x >= 99 ? null : x);

    // oldest first, as the server sends them (trace order)
    const dissents: any[] = [];
    if (has(r, 'Gap risk challenged'))
      dissents.push({
        role: 5, severity: 'Medium', topic: 'gap risk', summary: 'a stop can fill below its trigger', bar: 9, on_plan: 'v1', claim: detailOf(r, 'Gap risk challenged'),
        answer: 'Kept the $49.50 stop and sized to 40 shares so the gap case stays inside the limit.',
      });
    if (has(r, 'Tight stop challenged'))
      dissents.push({
        role: 5, severity: 'Low', topic: 'tight stop', summary: 'a stop inside the noise can trigger early', bar: 20, on_plan: 'v2', claim: detailOf(r, 'Tight stop challenged'),
        answer: 'Planner kept it: the stop guarantees the last 15 shares close above entry.',
      });

    // the plan exists once the planner proposed it, and stays when the proposal is declined (the proposal existed)
    const plan = has(r, 'Plan v1 proposed') ? planAt(r, k) : null;
    const reported = (role: number) => r.events.some((e) => e.tape && e.display?.role === role);

    const positionAt = (i: number) => {
      const hh = w.holdings(r, i);
      const bought = hh.fills.filter((f) => f.qty > 0);
      const qty = bought.reduce((n, f) => n + f.qty, 0);
      return {
        shares: hh.shares,
        avg_entry_price: qty ? fmt(divRound(bought.reduce((n, f) => n + f.qty * toCents(f.price), 0), qty)) : null,
      };
    };

    const proposed = k >= 10 && r.status !== 'Abstained';
    return {
      crew: w.crewStates(r).map((state, role) => ({ role, state })),
      lanes: lanes.map((l) => ({
        role: l.role, name: l.full, segs: l.segs.map(([start_bar, end_bar, kind]) => ({ start_bar, end_bar: open(end_bar), kind })), done_bar: open(l.done),
      })),
      phases: phases(r),
      // every bar: the Challenger dissents once it objected, the roles up to the planner support once they reported
      votes: ROLE_NAMES.map((_, role) => ({ role, stance: role === 5 && dissents.length ? 'dissent' : role <= 6 && reported(role) ? 'support' : 'standby' })),
      dissents,
      plan,
      // the plan as it stood at every session bar: null before the proposal and after the clock
      plan_by_bar: w.bars.map((_, i) => (plan && i >= rowOf(r, 'Plan v1 proposed')!.bar && i <= k ? planAt(r, i) : null)),
      // the strategy card's text, which the digest-bound proposal does not carry
      ...(proposed
        ? {
            proposal_extras: {
              rationale: 'A confirmed issuer release, an 8 bp spread and volume above the gate. Two headlines resolved to one release, so the event counted once.',
              runner_up_note: 'The breakout was confirmed by volume, but its conservative payoff was smaller.',
              // A §4.5: the chosen strategy and the runner-up with its recorded reason (names from the manifest label)
              chosen: { name: w.strategyOf(r).label, strategy_version: w.strategyOf(r).id, score_bp: '18.00' },
              runner_up: { name: 'Range breakout v2', symbol: 'ORLN', strategy_version: 'range-breakout@2', score_bp: '6.00', note: RUNNER_UP_NOTE },
            },
          }
        : {}),
      // A §4.5: the crew's thoughts and handoffs as of the clock (the reference's copy), the worst case now, the rationale
      thoughts: thoughtsOf(w, r),
      handoffs: handoffsOf(w, r),
      risk_now: riskNowOf(w, r),
      rationale_seqs: proposed ? rationaleSeqsOf(r) : [],
      quote: quoteAt(Math.min(k, 23)),
      // the quote at every session bar, for scrubbing: null after the clock
      quote_by_bar: w.bars.map((_, i) => (i <= k ? quoteAt(i) : null)),
      // the shares held and their average entry at every session bar: null after the clock
      position_by_bar: w.bars.map((_, i) => (i <= k ? positionAt(i) : null)),
      // the trade's entry, kept after the position is flat: null before the first buy
      trade: buyQty ? { entry_avg_price: fmt(avg!), entry_qty: buyQty } : null,
      market_pnl: fmtOrNull(w.markPnl(r, k)),
      // one entry per session bar; null after the clock (and, for P&L, before the first fill)
      pnl_by_bar: w.bars.map((_, i) => (i <= k ? fmtOrNull(w.markPnl(r, i)) : null)),
      spend_by_bar: w.bars.map((_, i) => (i <= k ? fmt(w.spendAt(r, i)) : null)),
      // sorted by bar; rows of one bar keep the trace order
      transcript: r.rows.map((x, i) => [i, x] as const).sort(([i, a], [j, b]) => a.bar - b.bar || i - j).map(([, x]) => ({ ...x })),
      position: h.fills.length
        ? {
            held_qty: h.shares, confirmed_protective_qty: r.status === 'Partial fill' ? 0 : h.shares, desired_protective_qty: h.shares,
            uncovered_qty: r.status === 'Partial fill' ? h.shares : 0, avg_entry_price: fmtOrNull(avg),
          }
        : null,
    };
  }

  /** the server's role phase pill (crates/storage runs_read.rs `phase`): research roles are Complete, the Monitor monitors an active order */
  const phaseOf = (status: string, index: number) =>
    status === 'Abstained' ? 'Skipped' : index <= 6 ? 'Complete' : index === 7 && ACTIVE.includes(status) ? 'Monitoring' : status === 'Closed' ? 'Complete' : 'Waiting';

  /**
   * The Market run snapshot (wall clock), additive to the fixture shape: `run.run_source = 'market'`, `run.fixture = null`,
   * `run.market_symbol`; `clock.clock_kind = 'wall'`; every bar number is the minute of the regular session (bars carry
   * theirs in `bar`); the per-bar arrays run parallel to `bars` by position; `as_of` is the server's wall time of the read.
   */
  function marketView(r: RunRec, snap: any) {
    const off = MARKET_OFFSET;
    const sh = (b: number | null | undefined) => (typeof b === 'number' ? b + off : b);
    const planView = (p: any) =>
      p && {
        ...p,
        time_limit_bar: sh(p.time_limit_bar),
        levels: p.levels.map((l: any) => ({ ...l, from_bar: sh(l.from_bar), ...('hit_bar' in l ? { hit_bar: sh(l.hit_bar) } : {}) })),
        revisions: p.revisions.map((x: any) => ({ ...x, bar: sh(x.bar) })),
      };
    // a wall-clock snapshot holds minutes 0..clock.bar since the open: the 30 minutes before the fixture's story repeat
    // the opening price (no stored venue bar), then the closed minutes up to the clock; every per-bar series has that length
    const upTo = <T,>(list: T[]) => list.slice(0, r.bar + 1);
    const before = <T,>(list: T[], fill: T) => [...Array.from({ length: off }, () => fill), ...upTo(list)];
    const flat = fmt(OPEN0_CENTS);
    const early = Array.from({ length: off }, (_, i) => ({ bar: i, open: flat, high: flat, low: flat, close: flat }));
    const close = w.closes[Math.min(r.bar, 23)]!;
    const held = w.holdings(r).shares > 0;
    const connection = w.bookConnection(r.env);
    const feed = w.feedOf(connection?.connection_id);
    const left = r.expiresWall === undefined ? null : Math.max(0, Math.ceil((r.expiresWall - Date.now()) / 1000));
    const pending = w.isPending(r);
    return {
      ...snap,
      pnl_by_bar: before(snap.pnl_by_bar, null),
      spend_by_bar: before(snap.spend_by_bar, null),
      quote_by_bar: before(snap.quote_by_bar, null),
      position_by_bar: before(snap.position_by_bar, null),
      run_source: 'market',
      // contract MarketRunView
      market: {
        symbol: r.symbol,
        connection_id: connection?.connection_id ?? null,
        session_date: '2026-11-20',
        open_at: '2026-11-20T14:30:00Z',
        close_at: '2026-11-20T21:00:00Z',
        last_bar: 389,
        bars_from_venue: r.bar + 1,
        quote: { bid: fmt(close - 1), ask: fmt(close + 1), venue_ts: barTime(r.bar), feed, freshness: 'fresh', age_ms: 400, blocks_entry: false, indicative: feed === 'iex' },
        mark: held ? { price: fmt(close), source: 'bar_close', observed_at: barTime(r.bar) } : null,
        decision_expires_at: pending && r.expiresWall !== undefined ? new Date(r.expiresWall).toISOString().replace('.000', '') : null,
        decision_seconds_left: pending ? left : null,
        scoring_source: null,
        data_label: feed === 'iex' ? 'Real market data · Alpaca IEX feed' : 'Real market data · Alpaca SIP feed',
      },
      session_label: `${r.symbol} · market session · wall clock`,
      instrument: { instrument_id: r.symbol, symbol: r.symbol, name: r.symbol, horizon: 'Intraday' },
      bars: [...early, ...upTo(snap.bars).map((b: any) => ({ ...b, bar: b.bar + off }))],
      events: snap.events.map((e: any) => w.eventView(r, e)),
      transcript: snap.transcript.map((x: any) => ({ ...x, bar: x.bar + off, title: w.symbolText(r, x.title), detail: w.symbolText(r, x.detail) })),
      lanes: snap.lanes.map((l: any) => ({ ...l, done_bar: sh(l.done_bar), segs: l.segs.map((g: any) => ({ ...g, start_bar: sh(g.start_bar), end_bar: sh(g.end_bar) })) })),
      phases: snap.phases.map((p: any) => ({ ...p, start_bar: sh(p.start_bar), end_bar: sh(p.end_bar) })),
      dissents: snap.dissents.map((d: any) => ({ ...d, bar: sh(d.bar) })),
      thoughts: snap.thoughts.map((t: any) => ({ ...t, bar: sh(t.bar) })),
      handoffs: snap.handoffs.map((h: any) => ({ ...h, bar: sh(h.bar) })),
      plan: planView(snap.plan),
      plan_by_bar: before(snap.plan_by_bar.map(planView), null),
    };
  }

  function snapshot(r: RunRec) {
    const base = fixtureSnapshot(r);
    return r.source === 'market' ? marketView(r, base) : base;
  }

  /**
   * The run's envelopes with `payload.intent_id` as the server writes it: the entry fills carry the entry intent, each
   * `exit.triggered` its own, the next sell fill the pending exit's (consumed), and a sell with none (a flatten) its own.
   * Ids come from the run number and `seq`, so every snapshot gives the same ones.
   * shortcut: only the snapshot carries them, the streamed envelopes (world.ts syncEvents/payloadOf) do not; add them there when the Room reads intents off the stream.
   */
  function withIntents(r: RunRec) {
    const n = Number(r.id.slice(2));
    const own = (seq: number) => uuid(1_000_000 + n * 1000 + seq);
    let pending: string | null = null;
    return r.events.map((e: any) => {
      let intent: string | undefined;
      if (e.type === 'exit.triggered') intent = pending = own(e.seq);
      else if (e.type === 'fill.booked' && Number(e.display?.qty ?? 0) < 0) [intent, pending] = [pending ?? own(e.seq), null];
      else if (e.type === 'fill.booked') intent = uuid(20000 + n);
      return intent === undefined ? e : { ...e, payload: { ...e.payload, intent_id: intent } };
    });
  }

  function fixtureSnapshot(r: RunRec) {
    const { events_tape: _t, $events_rule: _r, ...tmpl } = w.base.getRunSnapshot as any;
    const k = r.bar;
    const lanes = w.laneData(r);
    const waiting = w.isPending(r) ? 'You' : TERMINAL.includes(r.status) ? 'Nothing'
      : ({ Accepted: 'Entry fill', 'Partial fill': 'Last 24 shares', Open: 'Target 1 or stop', Exiting: 'Stop or target 2' } as Record<string, string>)[r.status] ?? 'Evidence';
    const roleStates = (tmpl.role_states as any[]).map((t, i) => {
      const f = lanes[i]!.segs[0];
      const st = !f || f[0] > k ? 'Queued' : k >= lanes[i]!.done ? 'Complete' : 'Working';
      const kind = lanes[i]!.segs.find((s) => k >= s[0] && k < s[1])?.[2];
      const pin = r.pins[i];
      return {
        ...t, phase: phaseOf(r.status, i),
        swimlane_state: st === 'Queued' ? 'queued' : st === 'Complete' ? 'complete' : kind === 'tool' ? 'reading' : kind === 'wait' ? 'waiting' : 'evaluating',
        source: 'Fixture E-' + (14 + i), profile_revision: pin.revision, model: pin.model,
        input_tokens: st === 'Queued' ? null : ROLE_TOKENS[i]![0], output_tokens: st === 'Queued' ? null : ROLE_TOKENS[i]![1],
        cost: st === 'Queued' ? null : fmt(ROLE_COST[i]!),
      };
    });
    return {
      ...clone(tmpl), ...projection(r), run: w.runView(r), clock: w.clockView(r), bars: w.bars, events: withIntents(r), role_states: roleStates,
      last_seq: r.events.length, decision: decisionView(r),
      spend: { settled: fmt(w.spendAt(r, k)), pending_attempts: 0, currency: 'USD' }, waiting_for: waiting, live_authority: r.env === 'live' && w.liveReady(),
    };
  }

  // ---- flatten ---------------------------------------------------------------------------------------------
  function flattenPlan(accountId: string, digestValue?: string) {
    const env = w.envOfAccount(accountId);
    const held = w.heldRun(env);
    const working = w.runsOf(env).find((r) => r.status === 'Accepted' || r.status === 'Partial fill');
    return {
      plan_digest: digestValue ?? digest(w.runsOf(env).reduce((n, r) => n + r.events.length, 0)),
      account_id: accountId,
      lines: held ? [{ instrument_id: 'SYN:KITE', sell_qty: w.holdings(held).shares, held_qty: w.holdings(held).shares, mandate_id: held.mandateId }] : [],
      cancels: working ? [uuid(20000 + Number(working.id.slice(2)))] : [],
      blocked_reasons: [] as string[],
      status: null as string | null,
      estimated_price: held ? fmt(w.closeAt(held.bar)) : null,
      market_session: 'regular',
      cancel_leaves: working ? [{ intent_id: uuid(20000 + Number(working.id.slice(2))), leaves_qty: 40 - w.holdings(working).fills.filter((f) => f.qty > 0).reduce((n, f) => n + f.qty, 0) }] : [],
    };
  }

  return {
    listRuns: (p) => ({ items: w.runsOf(w.envOfAccount(p.accountId!)).map(w.runView), next_cursor: null }),
    getRun: (p) => w.runView(w.findIn(p.runId!, p.environment)),
    getRunSnapshot: (p) => snapshot(w.findIn(p.runId!, p.environment)),
    streamRunEvents: (p) => {
      const r = w.findIn(p.runId!, p.environment);
      return { items: r.events.filter((e) => e.seq > Number(p.after ?? 0)).map((e) => w.eventView(r, e)), last_seq: r.events.length };
    },
    startRun: (p, body) => {
      const m = w.mandate(p.mandateId!);
      const market = body?.run_source === 'market';
      // desk-api: a market run needs a symbol of the market universe and takes no fixture; a fixture run needs one
      if (market) {
        if (body.fixture !== undefined) throw new Failure(422, 'VALIDATION', 'A market run has no fixture.', { violations: [{ field: 'fixture', message: 'not allowed' }] });
        const symbol = String(body.symbol ?? '').trim().toUpperCase();
        if (!symbol) throw new Failure(422, 'VALIDATION', 'A market run needs a symbol.', { violations: [{ field: 'symbol', message: 'required' }] });
        // the universe of the book's OWN connection (live: the one chosen in live access, never the paper one)
        if (!w.marketSymbols(m.env).includes(symbol)) throw new Failure(422, 'NOT_IN_UNIVERSE', `${symbol} is not in the market universe of the ${m.env} connection.`);
      } else if (body?.run_source !== undefined && body.run_source !== 'fixture') {
        throw new Failure(422, 'VALIDATION', 'run_source must be fixture or market.');
      }
      const g = m.env === 'live' ? w.gate(m, undefined, market) : null;
      if (g?.kind === 'live') w.refuse(g);
      const r = market ? w.newRun(m, '', { symbol: String(body.symbol).trim().toUpperCase() }) : w.newRun(m, body?.fixture ?? 'earnings-session');
      // contract (Run.terminal_reason_code): a fixture startRun response is the stored idempotent body and does not carry the code
      const { terminal_reason_code: code, ...stored } = w.runView(r) as ReturnType<typeof w.runView> & { terminal_reason_code?: string };
      return market && code ? { ...stored, terminal_reason_code: code } : stored;
    },
    controlRunClock: (p, body) => {
      const r = w.findIn(p.runId!, p.environment);
      if (r.source === 'market') throw new Failure(409, 'CONFLICT', 'A Market run follows the wall clock: it cannot be paused, sped up or advanced.');
      if (body.action === 'pause') r.paused = true;
      if (body.action === 'resume') r.paused = false;
      if (body.action === 'speed') r.speed = body.speed;
      if (body.action === 'advance') w.advance(r, r.bar + 1);
      w.hub.emit(r.uuid, 'clock', w.clockView(r));
      return w.clockView(r);
    },
    getDecision: (p) => decisionView(decisionRun(p.decisionId!)),
    // A §4.2: the whole grid while the decision waits for you (a drag snaps to an index); 200 with editable false after
    getPlanOptions: (p) => w.planGrid(decisionRun(p.decisionId!)),
    approveDecision: (p, body) => {
      const r = decisionRun(p.decisionId!);
      // desk-api: a live approval must carry the user's acknowledgement of the live terms; paper never sends it
      if (r.env === 'live' && body?.live_acknowledged !== true)
        throw new Failure(422, 'VALIDATION', 'Confirm that this order uses real money before approving a live entry.', { violations: [{ field: 'live_acknowledged', message: 'required' }] });
      // A §4.3: an optional plan_override {stop_trigger, target2, terms_digest}; checked in the server's order
      const { replayed } = w.approve(r, body?.plan_override ?? null);
      return disposition(r, 'approved', replayed);
    },
    declineDecision: (p) => {
      const r = decisionRun(p.decisionId!);
      const { replayed } = w.decline(r);
      return disposition(r, 'declined', replayed);
    },
    requoteDecision: (p) => {
      const r = decisionRun(p.decisionId!);
      if (!w.isPending(r)) throw new Failure(409, 'CONFLICT', 'This proposal cannot be requoted.');
      if (r.source === 'market') throw new Failure(409, 'CONFLICT', 'A Market decision cannot be requoted. Start a new run for fresh quotes.');
      r.decisionId = uuid(w.ids());
      w.publish(r);
      return decisionView(r);
    },
    // fresh terms for an expired Market decision: a NEW Market run on the same symbol, researched on fresh quotes; its
    // decision always needs a human (201 Decision, run_id = the new run); 409 with the reason otherwise
    requoteMarketRun: (p) => {
      const r = w.findIn(p.runId!, p.environment);
      if (r.source !== 'market') throw new Failure(409, 'CONFLICT', 'Only a Market run can be requoted.');
      if (!w.isPending(r) || !w.marketExpired(r)) throw new Failure(409, 'CONFLICT', 'Only an expired Market decision can be requoted.');
      const m = w.mandate(r.mandateId);
      const next = w.newRun(m, '', { symbol: r.symbol! });
      if (next.status === 'Abstained') throw new Failure(409, 'CONFLICT', 'The fresh run abstained: ' + (next.reason ?? 'a research gate blocked the entry') + '.');
      next.auto = false;
      w.advance(next, 10);
      r.status = 'Declined';
      r.answer = 'decline';
      r.reason = `The decision expired. Requoted as ${next.id}.`;
      // desk-api (crates/storage decisions.rs): one Execution row for the fresh decision
      w.log('Execution', `${w.livePrefix(r.env)}${r.id} · Requoted by ${w.actor()}`);
      w.publish(r);
      return decisionView(next);
    },
    previewFlatten: (p) => flattenPlan(p.accountId!),
    executeFlatten: (p, body) => {
      const env = w.envOfAccount(p.accountId!);
      // exits keep routing while the operator flag is on, even with live authority revoked (mapping §3)
      const exit = env === 'live' ? w.exitCheck() : null;
      if (exit) throw new Failure(403, 'LIVE_DISABLED', exit.message);
      const held = w.heldRun(env);
      if (!held) throw new Failure(409, 'CONFLICT', 'Nothing to flatten.');
      const plan = flattenPlan(p.accountId!, body?.plan_digest);
      w.flatten(held);
      return plan;
    },
  };
}
