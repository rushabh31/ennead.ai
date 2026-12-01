/** Desk data: account summary, equity history, opportunities. */
import { ACCOUNT_ID, barTime, type Env, type Handler, type World } from '../world';
import { CANDIDATES, equityMoveCents, MARKET_OPEN_CASH, T2_FIXTURE } from '../fixture';
import { fmt, pctStr, toCents, type Cents } from '../money';

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
const SLOPE = { '1W': 36, '1M': 24, '3M': 20 } as const;
const COUNT = { '1W': 7, '1M': 30, '3M': 65 } as const;
const DAY = 86_400_000;

export function desk(w: World): Record<string, Handler> {
  const newest = (env: Env) => w.runsOf(env)[0];

  function summary(env: Env) {
    const e = w.economics(env);
    const ms = w.mandates.filter((m) => m.env === env);
    const rs = w.runsOf(env);
    const first = ms[0];
    const run = newest(env);
    return {
      account_id: ACCOUNT_ID[env], environment: env, currency: 'USD',
      equity: fmt(e.equity), cash: fmt(e.cash), reserved: fmt(e.reserved), available: fmt(e.cash - e.reserved),
      net_trade_contribution: fmt(e.net), closed_trades: e.closedN, open_shares: e.open,
      active_mandates: ms.filter((m) => !m.paused && m.status === 'active').length, configured_mandates: ms.length,
      session_label: 'Friday, November 20, 2026 · Synthetic market session', market_session: 'synthetic', data_age_ms: 0,
      pending_approvals: rs.filter(w.isPending).length, connection_health: 'ok',
      partial_fill_unprotected: rs.some((r) => r.status === 'Partial fill'), watermark: rs.reduce((n, r) => n + r.events.length, 0),
      daily_loss: first
        ? { used: '0.00', limit: fmt(first.dayLoss), headroom: fmt(first.dayLoss), latched: false, reset_label: '16:00 ET' }
        : null,
      clock_now: run ? barTime(Math.min(run.bar, 23)) : w.now(),
      // FIX-MKT2: only when the book holds or held Market positions; the mock always has a fresh bar close to mark with
      ...(rs.some((r) => r.source === 'market' && w.holdings(r).fills.length)
        ? (() => {
            const open = rs.filter((r) => r.source === 'market' && w.holdings(r).shares > 0).length;
            return {
              market_valuation: {
                open_lots: open, marked_lots: open, at_cost_lots: 0,
                // net_trade_contribution counts final trade receipts only: a Market trade still open has none yet
                trades_without_final_receipt: rs.filter((r) => r.source === 'market' && r.status !== 'Closed' && w.holdings(r).fills.length).length,
              },
            };
          })()
        : {}),
    };
  }

  /** `anchor` (query) adds the change from that point to `end`, so the UI never subtracts money. */
  function equityHistory(env: Env, range: '1W' | '1M' | '3M', anchor?: string) {
    const n = COUNT[range] ?? COUNT['1M'];
    const slope = SLOPE[range] ?? SLOPE['1M'];
    const move = (i: number): Cents => equityMoveCents(i, slope);
    const end = w.economics(env).equity;
    const vals = Array.from({ length: n }, (_, i) => end + move(i) - move(n - 1));
    const t0 = Date.UTC(2026, 10, 20);
    const dates = vals.map((_, i) => new Date(t0 - (n - 1 - i) * DAY).toISOString().slice(0, 10));
    const label = (d: string) => `${MONTHS[Number(d.slice(5, 7)) - 1]} ${d.slice(8, 10)}`;
    const base = {
      range, currency: 'USD', illustrative: true, end: fmt(end), points: vals.map(fmt),
      axis_labels: [label(dates[0]!), label(dates[Math.floor((n - 1) / 2)]!), label(dates[n - 1]!)],
      dates, changes: vals.map((v, i) => fmt(i ? v - vals[i - 1]! : v - toCents(MARKET_OPEN_CASH[env]))),
    };
    if (anchor === undefined) return base;
    const at = Math.max(0, Math.min(n - 1, Number(anchor) || 0));
    return { ...base, anchor: { index: at, date: dates[at], change: fmt(end - vals[at]!), change_pct: pctStr(end - vals[at]!, vals[at]!),
        // per point: value[i] against the anchor point (the server extension; the UI never subtracts)
        changes: vals.map((v) => fmt(v - vals[at]!)), change_pcts: vals.map((v) => pctStr(v - vals[at]!, vals[at]!)) } };
  }

  /**
   * `getAttention` (A §4.6): the single source of the Desk queue and Ask's "What needs me", in order: decisions (soonest
   * expiry first), shares held without a confirmed stop, paused entries, paused mandates, staged models. The predicates
   * and the watermark are the summary's, so the Desk's all-clear guard agrees with `pending_approvals` and
   * `partial_fill_unprotected`.
   */
  function attention(env: Env) {
    const rs = w.runsOf(env);
    const expiresOf = (r: (typeof rs)[number]) =>
      r.source === 'market' && r.expiresWall !== undefined ? new Date(r.expiresWall).toISOString().replace('.000', '') : barTime(15);
    const decisions = rs
      .filter(w.isPending)
      .map((r) => ({
        kind: 'decision' as const, run_id: r.uuid, display_id: r.id, decision_id: r.decisionId, symbol: r.source === 'market' ? r.symbol! : 'KITE',
        expires_at: expiresOf(r), environment: env,
      }))
      .sort((a, b) => Date.parse(a.expires_at) - Date.parse(b.expires_at));
    const unprotected = rs
      .filter((r) => r.status === 'Partial fill')
      .map((r) => {
        const held = w.holdings(r).shares;
        return {
          kind: 'unprotected' as const, run_id: r.uuid, display_id: r.id, symbol: r.source === 'market' ? r.symbol! : 'KITE', held_qty: held,
          confirmed_protective_qty: 0, working_qty: 40 - held, working_limit_price: '50.05',
        };
      });
    const staged = w.routingSummary(env).staged;
    return {
      account_id: ACCOUNT_ID[env], environment: env, watermark: rs.reduce((n, r) => n + r.events.length, 0),
      items: [
        ...decisions,
        ...unprotected,
        ...(w.accounts[env].paused ? [{ kind: 'entries_paused' as const, environment: env }] : []),
        ...w.mandates.filter((m) => m.env === env && m.paused).map((m) => ({ kind: 'mandate_paused' as const, mandate_id: m.id, mandate_name: m.name })),
        ...(staged > 0 ? [{ kind: 'models_staged' as const, staged, environment: env }] : []),
      ],
    };
  }

  /** the Target 2 world's candidates name its strategy version (rulings §13: the t2 fixture copy says v5) */
  const t2 = w.fixture === T2_FIXTURE;
  const relabel = (s: string) => (t2 ? s.replace('event-continuation@3', 'event-continuation@5').replace('Event continuation v3', 'Event continuation v5') : s);

  function opportunities(env: Env) {
    const run = newest(env);
    return {
      run_id: run?.uuid ?? null, display_id: run?.id ?? null, as_of: w.now(), last_evaluation_at: '2026-11-20T15:08:00Z',
      next_trigger: 'A new issuer event or quote',
      items: CANDIDATES.map((c, i) => {
        const own = { strategy_version: relabel(c.strategy_version), strategy: c.strategy, score: c.score, state: c.state, rejection_code: c.rejection_code, edge: c.edge, tail: c.tail, note: c.why };
        const alts = c.alts.map(([label, bp, reason]) => {
          const name = relabel(label);
          const m = /^(.*) v(\d+)$/.exec(name)!;
          return {
            strategy_version: m[1]!.toLowerCase().replace(/ /g, '-') + '@' + m[2], strategy: m[1], score: bp,
            state: bp !== null && !bp.startsWith('-') ? 'Eligible' : 'Skipped', rejection_code: null, edge: null, tail: null, note: reason,
          };
        });
        return {
          instrument_id: c.instrument_id, sym: c.sym, name: c.name, strategy: c.strategy, strategy_version: relabel(c.strategy_version),
          v: t2 && c.strategy_version === 'event-continuation@3' ? 5 : c.version,
          score: c.score, edge: c.edge, tail: c.tail, ev_net: c.ev_net, state: c.state, why: c.why, rejection_code: c.rejection_code,
          candidate_rank: i + 1, horizon: 'Intraday', valid_until: c.valid_until, pairs: [own, ...alts],
        };
      }),
    };
  }

  return {
    getAccountSummary: (p) => summary(w.envOfAccount(p.accountId!)),
    getEquityHistory: (p) => equityHistory(w.envOfAccount(p.accountId!), p.range as '1W', p.anchor),
    getLatestOpportunities: (p) => opportunities(w.envOfAccount(p.accountId!)),
    getRunOpportunities: (p) => opportunities(w.find(p.runId!).env),
    getAttention: (p) => attention(w.envOfAccount(p.accountId!)),
  };
}
