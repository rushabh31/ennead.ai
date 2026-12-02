/**
 * Evidence of a run (`getRunEvidence`, A §4.4): the cards behind the transcript, each linked to the trace events that cite
 * it (`event_seqs`, many-to-many, the reference's EV_LINK). Fixture runs serve the reference's EVID copy (rulings:
 * fixture parity) with its E-n numbers; `source_label` is the source name only, and `verification` is the card's honest
 * provenance (rulings §18: the UI shows `synthetic feed` on fixture runs by `run_source`). Market runs serve neutral copy: their News cards are
 * `vendor_reported` headlines (no body), and no string says "issuer" or "confirmed".
 */
import { Failure } from '../failure';
import { fmt, usd } from '../money';
import { EV_LINK, EVID, type EvidRow } from '../reference';
import { clockAt, MARKET_OFFSET, type Handler, type RunRec, type World } from '../world';

const NEWS = new Set([11, 12, 13]);
const NEWS_SOURCE = 'Alpaca news';

/** The Market copy of the cards whose fixture text is about an issuer release (A §4.4: Market news is vendor-reported). */
function marketRow(row: EvidRow, sym: string): EvidRow {
  const [id, role, section, type, , , , seen] = row;
  const headline = (title: string): EvidRow => [id, role, section, type, title, '', NEWS_SOURCE, seen, [['Kind', 'Vendor-reported']]];
  switch (id) {
    case 11:
      return headline(`${sym} raises full-year revenue outlook after early contract renewal`);
    case 12:
      return headline(`${sym} lifts outlook on contract renewal`);
    case 13:
      return headline(`${sym} boosts FY guidance; shares indicated higher`);
    case 14:
      return [id, role, section, type, 'Three headlines, one event',
        'All three vendor headlines describe the same news item from 09:58, so it is counted once. Nothing similar in the previous 30 days, and it arrived during the regular session inside the strategy’s entry window.',
        'News analyst · source resolution', seen, [['Independent events', '1'], ['Prior similar item (30 d)', 'None'], ['Entry window closes', '10:15 ET']]];
    case 22:
      return [id, role, section, type, 'Only one independent source',
        'The thesis rests on a single news item from one vendor. No second independent report exists. A correction or withdrawal would end the thesis at once.',
        'Challenger · source independence', seen, [['Independent sources', '1 (vendor)'], ['Thesis ends if', 'News corrected']]];
    case 28:
      return [id, role, section, type, 'Stop acknowledged for all 40 shares',
        'The protective stop was acknowledged by the gateway and covers the whole position. No share is uncovered.', row[6], seen, row[8]];
    case 33:
      return [id, role, section, type, 'Momentum is fading',
        'The 10:21 candle closed lower at 50.72 on 41,000 shares, less than half the previous minute. No new headline. The position is held because the raised stop already protects it.',
        row[6], seen, [['Close', '50.72 (prior 50.80)'], ['Volume', '41k (prior 96k)'], ['New headlines', 'None']]];
    default:
      return row;
  }
}

/**
 * The card's honest provenance (rulings §18: the UI shows `synthetic feed` for every card of a fixture run, keyed on
 * `run_source`). News: the issuer release and its syndicated copies on fixture runs, vendor-reported on Market runs;
 * gateway cards are broker reports, the receipt is the ledger, the pinned inputs a snapshot, everything else computed.
 */
function verificationOf(id: number, type: string, market: boolean): string {
  if (NEWS.has(id)) return market ? 'vendor_reported' : id === 11 ? 'synthetic_issuer_release' : 'syndication';
  return type === 'Broker' ? 'broker' : type === 'Ledger' ? 'ledger' : type === 'Snapshot' ? 'snapshot' : 'computed';
}

export function evidence(w: World): Record<string, Handler> {
  /** a Target 2 world replaces the trailing exit's cards (34–37) with the final target's rule, fill and receipt */
  function t2Rows(r: RunRec): Map<number, EvidRow> {
    const x = w.t2Exit(r);
    if (!x) return new Map();
    const t2 = fmt(w.effectiveOf(r).t2!);
    const close = fmt(w.closes[x.trigger]!);
    const fill = w.closes[x.fill]!;
    const rc = w.receiptOf(r);
    const at = (bar: number, s: string) => clockAt(bar) + ':' + s;
    return new Map<number, EvidRow>([
      [34, [34, 7, 'exit', 'Rule', 'Target 2 rule fired', `The ${clockAt(x.trigger)} candle closed at ${close}, above the ${t2} final target. The plan says sell the remaining 15 shares. This is a rule, not a judgement.`,
        'Position monitor · exit rules', at(x.trigger, '00'), [['Close', close], ['Target 2', t2], ['Action', 'Sell 15']]]],
      [35, [35, -1, 'exit', 'Broker', `Fill: sold 15 at ${usd(fill)}`, 'The position is flat. Four fills in total.', 'Gateway · execution report', at(x.fill, '04'),
        [['Filled', `15 @ ${usd(fill)}`], ['Held', '0']]]],
      [36, [36, 8, 'exit', 'Ledger', 'The receipt, rebuilt from the fills',
        `Proceeds of ${usd(rc.proceeds)} against a basis of ${usd(rc.basis)} give a gross gain of ${usd(rc.gross)}. Four fills cost ${usd(rc.fees)}. Model spend of ${usd(rc.llm)} and ${usd(rc.other)} of other allocated costs bring the net to ${usd(rc.net)}.`,
        'Outcome reviewer · ledger', at(x.fill, '30'),
        [['Proceeds', `25 × 50.80 + 15 × ${fmt(fill)} = ${usd(rc.proceeds)}`], ['Basis', usd(rc.basis)], ['Gross', '+' + usd(rc.gross)], ['Broker fees', '−' + usd(rc.fees)],
          ['Model + other', '−' + usd(rc.llm + rc.other)], ['Net', '+' + usd(rc.net)]]]],
      [37, [37, 8, 'exit', 'Check', 'Forecast against outcome',
        `The conservative forecast was $7.20. The trade made ${usd(rc.gross)} before costs. Target 2 was reached and the last 15 shares were sold there. One good result does not validate the strategy; it is added to the sample.`,
        'Outcome reviewer · attribution', at(x.fill, '30'), [['Forecast (lower bound)', '$7.20'], ['Realized gross', usd(rc.gross)], ['Target 2 reached', 'Yes'], ['Exit cause', 'Target 2']]]],
    ]);
  }
  const LINK: Record<string, number[]> = { ...EV_LINK, 'Target 2 reached': [34], 'Target 2 filled': [35] };

  /** every card the run cites up to `bar`, numbered by the reference's E-n (citation order, stable as the clock moves) */
  function cardsOf(r: RunRec, bar: number) {
    const market = r.source === 'market';
    const sym = market ? r.symbol! : 'KITE';
    const replaced = t2Rows(r);
    const cards = new Map<number, { row: EvidRow; bar: number; seqs: number[] }>();
    for (const row of r.rows as { seq: number; bar: number; title: string }[]) {
      if (row.bar > bar) continue;
      for (const id of LINK[row.title] ?? []) {
        // an abstained run shows what was known before the gate, and the gate's own card
        if (r.status === 'Abstained' && id !== 40 && row.bar > 4) continue;
        const known = cards.get(id);
        if (known) {
          if (!known.seqs.includes(row.seq)) known.seqs.push(row.seq);
          continue;
        }
        const base = replaced.get(id) ?? EVID.find((x) => x[0] === id)!;
        cards.set(id, { row: market ? marketRow(base, sym) : base, bar: row.bar, seqs: [row.seq] });
      }
    }
    const text = (s: string) => w.symbolText(r, w.versionText(r, s));
    return [...cards.values()]
      .sort((a, b) => a.row[0] - b.row[0])
      .map(({ row, bar: at, seqs }) => {
        const [id, role, section, type, title, body, source, seen, facts] = row;
        return {
          number: id,
          ref: NEWS.has(id) ? `E-${id}@1` : `T-${seqs[0]}`,
          section, type, role,
          bar: at + (market ? MARKET_OFFSET : 0),
          event_seqs: [...seqs].sort((p, q) => p - q),
          seen_at_label: seen,
          title: text(title),
          body: text(body),
          source_label: source,
          verification: verificationOf(id, type, market),
          facts: facts.map(([k, v]) => [text(k), text(v)]),
          // vendor headlines are third-party text: shown as plain text only
          untrusted: market && NEWS.has(id),
          syndicated_of: NEWS.has(id) && id !== 11 ? 'E-11@1' : null,
          correction_of: null,
        };
      });
  }

  return {
    // the autonomous team's questions (contract: listRunQuestions, answerRunQuestion): the fixture crew never asks one
    listRunQuestions: (p) => (w.findIn(p.runId!, 'paper'), { items: [] }),
    answerRunQuestion: (p) => {
      w.findIn(p.runId!, 'paper');
      throw new Failure(404, 'NOT_FOUND', 'Question not found.');
    },
    getRunEvidence: (p) => {
      const r = w.findIn(p.runId!, p.environment);
      const off = r.source === 'market' ? MARKET_OFFSET : 0;
      const asked = p.bar === undefined || p.bar === '' ? r.bar : Math.max(0, Number(p.bar) - off);
      const bar = Math.min(Number.isFinite(asked) ? asked : r.bar, r.bar);
      const cards = cardsOf(r, bar);
      return {
        run_id: r.uuid,
        run_source: r.source === 'market' ? 'market' : 'fixture',
        as_of_bar: bar + off,
        // the three headlines resolve to one release: one independent event once any is visible
        independent_events: cards.some((c) => NEWS.has(c.number)) ? 1 : 0,
        cards,
      };
    },
  };
}
