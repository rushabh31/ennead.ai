/**
 * The crew projections of the Room snapshot (A §4.5, §5.5) for the mock: `thoughts` and `handoffs` in A's shapes, with
 * the reference's copy (THOUGHTS and teamEdges of docs/design/ennead-v8-reference.html, rulings: fixture parity), and
 * `risk_now`, `rationale_seqs`. Money is integer cents; responses carry strings.
 */
import { fmt, usd, type Cents } from './money';
import { ABSTAIN_THOUGHT, THOUGHTS } from './reference';
import type { RunRec, World } from './world';

type Row = { seq: number; event_id: string; bar: number; role: number };

/** The event a crew item belongs to: the role's first row at or after `bar`, else the last row up to `bar`. */
function anchorOf(r: RunRec, bar: number, role: number): Row | undefined {
  const rows = r.rows as Row[];
  return rows.find((x) => x.role === role && x.bar >= bar && x.bar <= r.bar) ?? [...rows].reverse().find((x) => x.bar <= bar) ?? rows[0];
}

/** thoughtsFor: one or two lines per role, cut at the run's path (abstain, decline, cancel, flatten, auto) and the clock */
export function thoughtsOf(w: World, r: RunRec) {
  const k = r.bar;
  let list: [number, number, string][];
  if (r.status === 'Abstained') {
    list = [...THOUGHTS.filter((t) => t[1] <= Math.min(k, 5)), ...(k >= 6 ? [ABSTAIN_THOUGHT] : [])];
  } else {
    const evs = w.eventsFor(r);
    const declined = r.status === 'Declined' || r.answer === 'decline';
    const lim = r.flat ? r.flat.bar - 1 : r.cancelled ? 11 : declined ? 10 : Math.max(...evs.map((e) => e.bar));
    let base = THOUGHTS;
    const x = w.t2Exit(r);
    if (x) {
      const t2 = w.effectiveOf(r).t2!;
      const receipt = w.receiptOf(r);
      base = [
        ...THOUGHTS.filter((t) => t[1] <= 20),
        [7, x.trigger, `The close is ${fmt(w.closes[x.trigger]!)}, above the ${fmt(t2)} final target. That is a rule, not a judgement: sell the last 15.`],
        [8, x.fill, `I rebuild the result from the fills, not from anyone’s summary: ${usd(receipt.gross)} gross, 40 cents of fees, ${usd(receipt.llm + receipt.other)} of model and other costs. Net ${usd(receipt.net)}.`],
      ];
    }
    list = base.filter((t) => t[1] <= Math.min(k, lim) && !(r.auto && t[0] === 0 && t[1] === 10));
  }
  return list.map(([role, bar, text]) => ({
    seq: anchorOf(r, bar, role)?.seq ?? 0,
    bar,
    role,
    text: w.symbolText(r, w.envText(r.env, w.versionText(r, r.auto ? text.replace('It fits every limit, so I am asking you.', 'It fits every limit you set, so I am sending it.') : text))),
    origin: 'fixture' as const,
    untrusted: false,
  }));
}

type Edge = [from: number, to: number, bar: number, label: string, detail: string, tension?: 1];

/** teamEdges: who handed what to whom, with the 5→6 disagreements and the person (−2) and gateway (−1) rows */
export function handoffsOf(w: World, r: RunRec) {
  const ok = r.answer === 'approve' || r.auto;
  const c = w.crewOf(r);
  const gapPx = c.stressExit;
  const E: Edge[] = [
    [0, 1, 3, 'Verify the release', 'Asked News to confirm the issuer release and check it is not a repeat.'],
    [0, 2, 5, 'Check liquidity', 'Asked Technical for the spread and trailing volume against the strategy gate.'],
    [0, 3, 6, 'Size the downside', 'Asked Quant for the payoff lower bound and the tail loss.'],
    [1, 4, 7, 'One release, counted once', 'two syndicated headlines resolve to a single issuer release.'],
    [2, 4, 7, '8 bp spread', 'spread 8 bp, inside the 15 bp ceiling. Volume clears the gate.'],
    [3, 4, 7, '$7.20 edge, $36 tail', 'lower bound on mean payoff $7.20, tail loss $36.00.'],
    [4, 6, 8, 'Event continuation v3', 'Chosen at 18 bp over Range breakout v2 at 6 bp.'],
    [5, 6, 9, 'Gap risk', `Challenger: a stop can fill below its trigger. A gap to ${usd(gapPx)} loses ${usd(c.stressLoss)}. Planner kept the stop and sized to 40 shares.`, 1],
    [6, -2, 10, 'Asks for your call', `Buy up to 40 KITE at $50.05 or better, stop ${usd(c.crewStop)}.`],
  ];
  if (ok) {
    E.push(
      r.auto
        ? [6, -1, 11, 'Authorized under mandate', 'The mandate allows automatic execution. Limits rechecked at commit.']
        : [-2, -1, 11, 'You approved', 'Your approval released the limit order to the gateway.'],
      [-1, 7, 13, '40 shares filled', 'Fills: 16 at $50.00 and 24 at $50.05. Monitor takes over the position.'],
      [7, -1, 19, 'Sell 25 at target 1', 'The close reached $50.75. Scale-out submitted, filled at $50.80.'],
      [7, 6, 20, 'Revise the plan', 'After the scale-out, Monitor asked for a new plan. Planner issued Plan v2 with the stop at $50.60.'],
      [5, 6, 20, 'Stop too tight', 'Challenger: $50.60 sits inside the last two candles’ range. Planner kept it to lock in the gain.', 1],
    );
    const x = w.t2Exit(r);
    if (x) {
      const receipt = w.receiptOf(r);
      E.push(
        [7, -1, x.trigger, 'Sell the rest at target 2', `The close of ${usd(w.closes[x.trigger]!)} reached ${usd(w.effectiveOf(r).t2!)}. Sold the last 15 at ${usd(w.closes[x.fill]!)}.`],
        [-1, 8, x.fill, 'Reconcile', `Four fills passed to the Reviewer: gross ${usd(receipt.gross)}, net ${usd(receipt.net)}.`],
      );
    } else {
      E.push(
        [7, -1, 22, 'Exit the rest', 'The close of $50.59 crossed the $50.60 stop. Exit submitted, filled at $50.60.'],
        [-1, 8, 23, 'Reconcile', 'Four fills passed to the Reviewer: gross $27.80, net $26.40.'],
      );
    }
  }
  const mx = r.status === 'Abstained' ? 5 : r.flat ? r.flat.bar - 1 : Math.max(...w.eventsFor(r).map((e) => e.bar));
  return E.filter((e) => e[2] <= mx && e[2] <= r.bar).map(([from, to, bar, label, detail, tension]) => {
    const at = anchorOf(r, bar, from < 0 ? to : from);
    return {
      seq: at?.seq ?? 0, bar, from, to, label: w.symbolText(r, w.versionText(r, label)), detail: w.symbolText(r, w.envText(r.env, detail)),
      tension: !!tension, event_id: at?.event_id ?? '',
    };
  });
}

/** `risk_now`: the worst case for the open position on effective terms; null when flat */
export function riskNowOf(w: World, r: RunRec) {
  const h = w.holdings(r);
  if (h.shares <= 0) return null;
  const avg: Cents = w.entryRef(r);
  const e = w.effectiveOf(r);
  const c = w.crewOf(r);
  const gapOffset = c.crewStop - c.stressExit;
  const gapPrice = e.stop - gapOffset;
  return {
    held_qty: h.shares,
    avg_entry_price: fmt(avg),
    protective_stop: fmt(e.stop),
    gap_offset: fmt(gapOffset),
    gap_price: fmt(gapPrice),
    loss_at_stop: fmt(h.shares * (e.stop - avg)),
    loss_at_gap: fmt(h.shares * (gapPrice - avg)),
    trailing_exit_close: fmt(c.trail),
    final_target: e.t2 === null ? null : fmt(e.t2),
  };
}

/** `rationale_seqs`: the research events of roles 1–4 up to the proposal (Market: the News analyst and the strategy selection) */
export function rationaleSeqsOf(r: RunRec): number[] {
  const roles = r.source === 'market' ? [1, 4] : [1, 2, 3, 4];
  const seqs = (r.events as { seq: number; display?: { role: number; bar: number } }[])
    .filter((e) => e.display && roles.includes(e.display.role) && e.display.bar <= 10)
    .map((e) => e.seq);
  return [...new Set(seqs)].sort((a, b) => a - b);
}
