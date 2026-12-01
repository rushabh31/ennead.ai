import { describe, expect, it } from 'vitest';
import { api, apiX } from '../../api/client';
import { firstRun, ids, MONEY, snapshotOf, useEnnead } from './helpers';

describe('mock server: paper book', () => {
  it('starts from the reference state', async () => {
    useEnnead();
    const me = await apiX.getMe();
    expect(me.accounts.map((a) => [a.environment, a.enabled, a.readable])).toEqual([['paper', true, true], ['live', false, true]]);
    expect(me.user.display_name).toBe('Rushabh');
    const s = await apiX.getAccountSummary(ids.paper);
    expect(s).toMatchObject({ cash: '25884.60', equity: '25884.60', reserved: '0.00', pending_approvals: 1, closed_trades: 0 });
    expect(s.daily_loss).toMatchObject({ limit: '100.00', headroom: '100.00' });
    const run = await firstRun('paper');
    expect(run).toMatchObject({ display_id: 'R-1042', status: 'Review ready', environment: 'paper' });
    const snap = await snapshotOf(run.run_id);
    expect(snap.clock).toMatchObject({ bar: 10, awaiting: 'approval' });
    expect(snap.waiting_for).toBe('You');
    expect(snap.votes.filter((v) => v.stance === 'support')).toHaveLength(6);
    expect(snap.votes.filter((v) => v.stance === 'dissent')).toHaveLength(1);
    expect(snap.votes.filter((v) => v.stance === 'standby')).toHaveLength(2);
    expect(snap.dissents.map((d) => [d.severity, d.bar, d.on_plan])).toEqual([['Medium', 9, 'v1']]);
    expect(snap.plan?.revision).toBe(1);
    expect(snap.plan?.levels.map((l) => [l.kind, l.price, l.qty, l.pnl])).toEqual([
      ['target2', '51.10', 15, '16.05'], ['target1', '50.75', 25, '18.00'], ['entry', '50.05', 40, null], ['stop', '49.50', 40, '-24.80'],
    ]);
    expect(snap.spend.settled).toBe('0.67');
    expect(snap.spend_by_bar).toHaveLength(24);
    expect(snap.pnl_by_bar).toHaveLength(24);
    expect(snap.spend_by_bar[11]).toBeNull();
    expect(snap.spend_by_bar[10]).toBe('0.67');
    expect(snap.quote).toEqual({ last: '49.88', change: '0.23', change_pct: '0.46' });
    expect(snap.decision).toMatchObject({ status: 'pending_approval', gate_message: null });
    expect(snap.decision?.review).toMatchObject({ cash_reservation: '2003.00', stop_trigger: '49.50', modeled_gap_loss: '46.60', planned_loss_allowance: '25.00', expected_model_cost: '0.84' });
    expect(snap.decision?.proposal).toMatchObject({ planned_loss: '24.80', stress_exit_price: '48.90', limit_price: '50.05', quantity: 40 });
    expect(snap.crew.map((c) => c.state)).toEqual(['idle', 'done', 'done', 'done', 'done', 'idle', 'tool', 'queued', 'queued']);
    // the planned phases, with `started`; the current one is open, the ones ahead carry their planned bars
    expect(snap.phases).toEqual([
      { name: 'Research', start_bar: 0, end_bar: 8, started: true },
      { name: 'Decide', start_bar: 8, end_bar: null, started: true },
      { name: 'Enter', start_bar: 11, end_bar: 14, started: false },
      { name: 'Manage', start_bar: 14, end_bar: 22, started: false },
      { name: 'Exit', start_bar: 22, end_bar: 24, started: false },
    ]);
    expect(snap.lanes.map((l) => l.role)).toEqual([0, 1, 2, 3, 4, 5, 6, 7, 8, -1, -2]);
    expect(snap.lanes.at(-1)!.segs).toEqual([{ start_bar: 10, end_bar: null, kind: 'wait' }]);
    expect(snap.lanes.at(-1)!.done_bar).toBeNull();
  });

  it('approve -> partial fill -> open -> target 1 -> exit -> closed -> receipt', async () => {
    const mock = useEnnead();
    const run = await firstRun('paper');
    const decisionId = run.decision_id!;
    const disposition = await api.approveDecision({ decisionId }, { digest: 'x' } as never);
    expect(disposition).toMatchObject({ disposition: 'approved', run_status: 'Accepted', replayed: false });
    let s = await apiX.getAccountSummary(ids.paper);
    expect(s).toMatchObject({ reserved: '2003.00', available: '23881.60', cash: '25884.60' });

    mock.advance(12);
    expect((await api.getRun({ runId: run.run_id })).status).toBe('Partial fill');
    let orders = await apiX.listOrders(ids.paper);
    expect(orders.items[0]).toMatchObject({ shares_held: 16, avg_entry_price: '50.00', mark_price: '50.00', market_pnl: '-0.10' });
    expect(orders.items[0]!.protection).toMatchObject({ confirmed_qty: 0, uncovered_qty: 16 });
    s = await apiX.getAccountSummary(ids.paper);
    expect(s).toMatchObject({ partial_fill_unprotected: true, open_shares: 16, reserved: '1202.90', cash: '25084.50' });

    mock.advance(13);
    orders = await apiX.listOrders(ids.paper);
    expect(orders.items[0]).toMatchObject({ status: 'Open', shares_held: 40, avg_entry_price: '50.03', market_pnl: '0.60' });
    let snap = await snapshotOf(run.run_id);
    expect(snap.position).toEqual({ held_qty: 40, confirmed_protective_qty: 40, desired_protective_qty: 40, uncovered_qty: 0, avg_entry_price: '50.03' });

    mock.advance(20);
    snap = await snapshotOf(run.run_id);
    expect(snap.run.status).toBe('Exiting');
    expect(snap.position?.held_qty).toBe(15);
    expect(snap.plan?.revision).toBe(2);
    expect(snap.plan?.levels.find((l) => l.kind === 'stop_raised')).toMatchObject({ price: '50.60', qty: 15, pnl: '8.55' });
    expect(snap.plan?.levels.map((l) => l.price)).toEqual(['51.10', '50.75', '50.60', '50.03', '49.50']);
    expect(snap.dissents.map((d) => d.severity)).toEqual(['Medium', 'Low']);

    mock.advance(23);
    const closed = await api.getRun({ runId: run.run_id });
    expect(closed.status).toBe('Closed');
    const r = await api.getRunReceipt({ runId: run.run_id });
    expect(r).toMatchObject({
      unique_executions: 4, entry_basis: '2001.20', exit_proceeds: '2029.00', gross_realized: '27.80', broker_fees: '0.40',
      broker_cash_change: '27.40', llm_total: '0.84', other_allocated: '0.16', net_contribution: '26.40', average_entry_price: '50.03',
    });
    expect((r.fills ?? []).map((f: any) => [f.side, f.quantity, f.price])).toEqual([['buy', 16, '50.00'], ['buy', 24, '50.05'], ['sell', 25, '50.80'], ['sell', 15, '50.60']]);
    s = await apiX.getAccountSummary(ids.paper);
    expect(s).toMatchObject({ cash: '25912.00', equity: '25912.00', reserved: '0.00', net_trade_contribution: '26.40', closed_trades: 1, open_shares: 0 });
    const perf = await apiX.getPerformance(ids.paper);
    expect(perf).toMatchObject({ gross_realized: '27.80', broker_fees: '0.40', model_charges: '0.84', other_costs: '0.16', net_contribution: '26.40' });
    expect(perf.by_strategy[0]).toMatchObject({ broker_fees: '0.40', model_and_other: '1.00', net: '26.40' });
    const list = await api.listReceipts({ accountId: ids.paper });
    expect(list.items[0]).toMatchObject({ status: 'Closed', broker_cash_change: '27.40', net_contribution: '26.40' });
    // per-bar arrays: market P&L after the last fill equals the closing cash change
    snap = await snapshotOf(run.run_id);
    expect(snap.pnl_by_bar[23]).toBe('27.40');
    expect(snap.pnl_by_bar[11]).toBeNull();
    expect(snap.pnl_by_bar[12]).toBe('-0.10');
    expect(snap.spend_by_bar[23]).toBe('0.84');
    expect(snap.market_pnl).toBe('27.40');
    expect(snap.crew.map((c) => c.state)).toEqual(['idle', 'done', 'done', 'done', 'done', 'idle', 'idle', 'idle', 'think']);
    expect(snap.phases.at(-1)).toEqual({ start_bar: 22, end_bar: 24, name: 'Exit', started: true });
    expect(snap.pnl_by_bar).toHaveLength(24);
  });

  it('declines, keeping the research cost on the receipt', async () => {
    useEnnead();
    const run = await firstRun('paper');
    const d = await api.declineDecision({ decisionId: run.decision_id! });
    expect(d).toMatchObject({ disposition: 'declined', run_status: 'Declined', intent_id: null });
    const r = await api.getRunReceipt({ runId: run.run_id });
    expect(r).toMatchObject({ receipt_kind: 'declined', llm_total: '0.84', net_contribution: '0.00' });
    const snap = await snapshotOf(run.run_id);
    expect(snap.spend.settled).toBe('0.67');
    expect(snap.events.at(-1)!.display).toMatchObject({ title: 'Proposal declined' });
  });

  it('flatten at bar 15 books a consistent receipt', async () => {
    const mock = useEnnead();
    const run = await firstRun('paper');
    await api.approveDecision({ decisionId: run.decision_id! }, {} as never);
    mock.advance(14);
    const preview = await apiX.previewFlatten(ids.paper);
    expect(preview).toMatchObject({ estimated_price: '50.19' });
    expect(preview.lines[0]).toMatchObject({ sell_qty: 40 });
    await api.executeFlatten({ accountId: ids.paper }, { plan_digest: preview.plan_digest } as never);
    const r = await api.getRunReceipt({ runId: run.run_id });
    // 16 @ 50.00 + 24 @ 50.05 bought, 40 sold at the bar-15 close of 50.13
    expect(r).toMatchObject({ entry_basis: '2001.20', exit_proceeds: '2005.20', gross_realized: '4.00', broker_fees: '0.30', broker_cash_change: '3.70', net_contribution: '2.70', unique_executions: 3 });
    const snap = await snapshotOf(run.run_id);
    expect(snap.clock).toMatchObject({ bar: 15, terminal: true });
    expect(snap.run.status).toBe('Closed');
    expect(snap.events.filter((e) => e.display?.title === 'Position flattened')).toHaveLength(1);
    expect(snap.phases.map((p) => p.name)).toEqual(['Research', 'Decide', 'Enter', 'Manage', 'Exit']);
    expect(snap.phases.at(-1)).toEqual({ name: 'Exit', start_bar: 15, end_bar: 16, started: true });
    expect(snap.pnl_by_bar[15]).toBe('3.70');
    // receipt identity: net = gross - fees - 1.00
    expect(Number(r.net_contribution)).toBeCloseTo(Number(r.gross_realized) - Number(r.broker_fees) - 1, 10);
  });

  it('flatten of a partial fill cancels the working entry', async () => {
    const mock = useEnnead();
    const run = await firstRun('paper');
    await api.approveDecision({ decisionId: run.decision_id! }, {} as never);
    mock.advance(12);
    const preview = await apiX.previewFlatten(ids.paper);
    expect(preview.cancels).toHaveLength(1);
    await api.executeFlatten({ accountId: ids.paper }, { plan_digest: preview.plan_digest } as never);
    const r = await api.getRunReceipt({ runId: run.run_id });
    expect(r).toMatchObject({ entry_basis: '800.00', exit_proceeds: '800.80', gross_realized: '0.80', broker_fees: '0.20', broker_cash_change: '0.60', net_contribution: '-0.40' });
  });

  it('cancels a working order before any fill', async () => {
    useEnnead();
    const run = await firstRun('paper');
    await api.approveDecision({ decisionId: run.decision_id! }, {} as never);
    const orders = await apiX.listOrders(ids.paper);
    expect(orders.items[0]!.orders[0]).toMatchObject({ cancelable: true, state: 'acknowledged' });
    const res = await apiX.cancelWorkingOrders(ids.paper);
    expect(res.canceled).toHaveLength(1);
    expect(res.canceled[0]).toMatchObject({ state: 'cancel_pending', cancelable: false });
    expect(res.skipped).toEqual([]);
    expect((await api.getRun({ runId: run.run_id })).status).toBe('Declined');
    expect((await api.getRunReceipt({ runId: run.run_id })).reason).toContain('cancelled');
    // nothing is working any more: the answer is empty, not an error (the contract documents 202, 403 and 404 only)
    expect(await apiX.cancelWorkingOrders(ids.paper)).toMatchObject({ canceled: [], skipped: [] });
    const snap = await snapshotOf(run.run_id);
    expect(snap.events.map((e) => e.display?.title)).toContain('Order cancelled');
  });

  it('starts runs from both fixtures', async () => {
    const mock = useEnnead();
    // an auto-paused queue: finish R-1042 first so the mandate has no outstanding order
    const { items: mandates } = await api.listMandates({ accountId: ids.paper });
    const earnings = await api.startRun({ mandateId: mandates[0]!.mandate_id }, { fixture: 'earnings-session' } as never);
    expect(earnings).toMatchObject({ display_id: 'R-1043', status: 'Researching' });
    mock.advance(10, earnings.run_id);
    expect((await api.getRun({ runId: earnings.run_id })).status).toBe('Review ready');
    const wide = await api.startRun({ mandateId: mandates[0]!.mandate_id }, { fixture: 'wide-spread-session' } as never);
    expect(wide).toMatchObject({ display_id: 'R-1044', status: 'Abstained', reason: 'Spread of 24 bp exceeds the 15 bp ceiling.' });
    const snap = await snapshotOf(wide.run_id);
    expect(snap.events.map((e) => e.display?.title)).toEqual(['Snapshot pinned', 'Release verified', 'Entry blocked']);
    expect(snap.phases.map((p) => p.name)).toEqual(['Research', 'Blocked']);
    expect(snap.plan).toBeNull();
    expect(snap.decision).toBeNull();
    const r = await api.getRunReceipt({ runId: wide.run_id });
    expect(r).toMatchObject({ receipt_kind: 'abstained', llm_total: '0.84' });
  });

  it('auto authority passes the approval and fills on its own', async () => {
    const mock = useEnnead();
    const { items } = await api.listMandates({ accountId: ids.paper });
    const m = items[0]!;
    await api.patchMandate({ mandateId: m.mandate_id }, { ...(m as any), authority: 'auto_paper' }, { ifMatch: m.revision });
    await api.activateMandate({ mandateId: m.mandate_id }, undefined, { ifMatch: m.revision + 1 });
    await api.declineDecision({ decisionId: (await firstRun('paper')).decision_id! });
    const run = await api.startRun({ mandateId: m.mandate_id }, { fixture: 'earnings-session' } as never);
    mock.advance(23, run.run_id);
    const done = await api.getRun({ runId: run.run_id });
    expect(done.status).toBe('Closed');
    const snap = await snapshotOf(run.run_id);
    expect(snap.transcript!.map((r) => r.title)).toContain('Authorized under mandate');
    expect(snap.events.map((e) => e.type)).toContain('approval.granted');
    expect(snap.lanes.at(-1)!.segs).toEqual([]);
  });

  it('every money string is an exact 2 dp decimal', async () => {
    const mock = useEnnead();
    const run = await firstRun('paper');
    await api.approveDecision({ decisionId: run.decision_id! }, {} as never);
    mock.advance(23);
    const snap = await snapshotOf(run.run_id);
    const eq = await apiX.getEquityHistory(ids.paper, '1M');
    for (const v of [eq.end, snap.quote!.change, snap.quote!.last, ...snap.spend_by_bar]) expect(v).toMatch(MONEY);
    for (const v of [...eq.points, ...eq.changes!]) expect(v).toMatch(MONEY);
    expect(eq.points.at(-1)).toBe('25912.00');
    expect(eq.end).toBe('25912.00');
    expect(eq.dates).toHaveLength(30);
    expect(eq.dates!.at(-1)).toBe('2026-11-20');
    expect(eq.axis_labels.at(-1)).toBe('Nov 20');
    // changes[0] is the first point against the opening cash
    expect(eq.changes).toHaveLength(30);
    expect(eq.changes![1]).toBe((Number(eq.points[1]) - Number(eq.points[0])).toFixed(2));
    expect(eq.anchor).toBeUndefined();
    const pinned = await apiX.getEquityHistory(ids.paper, '1W', 3);
    expect(pinned.points).toHaveLength(7);
    expect(pinned.anchor).toMatchObject({ index: 3, date: pinned.dates![3] });
    // the change from the pinned point to `end`, server computed
    expect(Number(pinned.anchor!.change)).toBeCloseTo(Number(pinned.end) - Number(pinned.points[3]), 6);
    expect(pinned.anchor!.change_pct).toMatch(MONEY);
    const first = await apiX.getEquityHistory(ids.paper, '1M', 0);
    expect(first.anchor).toMatchObject({ index: 0, date: first.dates![0] });
    const a = (first.anchor as any);
    expect(a.changes[0]).toBe('0.00');
    expect(a.change_pcts[0]).toBe('0.00');
    expect(a.changes).toHaveLength(30);
  });
});
