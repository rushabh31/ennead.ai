/**
 * Reference copy of docs/design/ennead-v8-reference.html, served by the mock in A's shapes (rulings: fixture parity):
 * EVID (evidence cards), THOUGHTS (what each agent is thinking) and EV_LINK. EVID and THOUGHTS are generated from the
 * reference verbatim; keep them byte-equal to it.
 */

/** [id, role, section, type, title, body, source, seen (ET), facts] */
export type EvidRow = [number, number, string, string, string, string, string, string, [string, string][]];
export const EVID: EvidRow[] = [
  [10,0,"setup","Snapshot","Inputs frozen for this run","Every agent reads the same pinned snapshot, so the run can be replayed exactly and nobody argues from different data.","Run coordinator","10:02:00",[["Snapshot","snap-42"],["Mandate revision","12"],["Universe","KITE, ORLN, VLTA, MRDN"],["Allowed strategy","Event continuation v3"]]],
  [11,1,"why","News","Kite Systems raises full-year revenue outlook after early contract renewal","“Kite Systems today raised its full-year revenue outlook to $412–418 million from $396–404 million, following the early renewal of its largest enterprise contract.”","Issuer newsroom · original release","09:58:12",[["Kind","Primary source"],["Old outlook","$396–404M"],["New outlook","$412–418M"],["Midpoint change","+3.8%"]]],
  [12,1,"why","News","Kite Systems lifts outlook on contract renewal","Wire rewrite of the issuer release. No additional facts.","Syndicated wire A","09:58:40",[["Kind","Repeat of E-11"],["New information","None"]]],
  [13,1,"why","News","KITE boosts FY guidance; shares indicated higher","Second wire rewrite of the same release. Adds only the pre-move price indication.","Syndicated wire B","09:59:05",[["Kind","Repeat of E-11"],["New information","None"]]],
  [14,1,"why","Check","Three headlines, one event","All three items trace to the single issuer release at 09:58. It is counted once. Nothing similar from Kite in the previous 30 days, so the event is new, and it arrived during the regular session inside the strategy’s entry window.","News analyst · source resolution","10:04:10",[["Independent events","1"],["Prior similar release (30 d)","None"],["Entry window closes","10:15 ET"]]],
  [15,2,"tradable","Quote","Spread is 8 bp","Best bid 49.67, best ask 49.71. The spread is 4 cents, or 8 basis points of the mid, inside the 15 bp ceiling the mandate sets for entries.","Market data · level 1 quote","10:06:00",[["Bid × size","49.67 × 1,200"],["Ask × size","49.71 × 900"],["Spread","8 bp"],["Ceiling","15 bp"]]],
  [16,2,"tradable","Feature","Volume is 2.6 times normal","184,000 shares traded in the last five minutes against a 20-day median of 71,000 for the same window. The strategy needs at least 1.5 times.","Market data · trailing volume","10:06:00",[["Last 5 min","184k"],["20-day median","71k"],["Ratio","2.6×"],["Gate","≥ 1.5×"]]],
  [17,2,"tradable","Feature","Higher lows since 10:02","Five of the last six one-minute candles made a higher low and price is above the session average price of 49.66.","Market data · one-minute bars","10:06:00",[["Higher lows","5 of 6"],["Session VWAP","49.66"],["Last","49.69"]]],
  [18,3,"payoff","Model","Conservative payoff is $7.20 per $2,000","Across 212 comparable guidance raises in liquid mid-caps, the strategy’s average net result over the next 30 minutes was $11.90 per $2,000. The 90% lower bound of that average is $7.20, and that lower bound is the figure used.","Quant model · walk-forward sample 2019–2026","10:07:20",[["Comparable events","212"],["Mean net payoff","$11.90"],["90% lower bound","$7.20"],["Win rate","58%"]]],
  [19,3,"payoff","Model","The worst 5% average a $36 loss","Expected shortfall at the 5% level is $36.00 per $2,000 after assumed costs. The single worst case in the sample lost $61.","Quant model · tail estimate","10:07:20",[["Tail loss (5%)","$36.00"],["Worst observed","−$61"],["Fees assumed","2 bp"],["Slippage assumed","3 bp"]]],
  [20,4,"strategy","Score","Event continuation v3 scores 18 bp","Every eligible strategy is scored the same way: the conservative payoff, minus one tenth of the tail loss, divided by the $2,000 at work. Event continuation wins by 12 bp. Meridian Labs was excluded before scoring because its 24 bp spread breaks the 15 bp ceiling.","Strategy selector · score formula v3","10:08:05",[["KITE · Event continuation v3","(7.20 − 3.60) ÷ 2,000 = 18 bp"],["ORLN · Range breakout v2","(4.20 − 3.00) ÷ 2,000 = 6 bp"],["VLTA · Trend following v4","(2.80 − 3.20) ÷ 2,000 = −2 bp"],["MRDN","Excluded · spread 24 bp"]]],
  [21,5,"risk","Scenario","A stop is a trigger, not a guarantee","In 9 of the 212 comparable events, price gapped at least 60 cents through the stop level before it could fill. A fill at $48.90 on 40 shares would lose $46.60, inside the $55 stress limit but close to it.","Challenger · gap stress test","10:09:10",[["Gapped through stop","9 of 212 (4.2%)"],["Scenario fill","$48.90"],["Scenario loss","−$46.60"],["Your stress limit","$55.00"]]],
  [22,5,"risk","Check","Only one independent source","The thesis rests on a single source. It is the issuer itself, which is the strongest kind, but no second independent confirmation exists. A correction or withdrawal would end the thesis at once.","Challenger · source independence","10:09:10",[["Independent sources","1 (issuer)"],["Thesis ends if","Release corrected"]]],
  [23,6,"plan","Rule","Why 40 shares","Size comes from the loss you allow, not from conviction. $25.00 per trade, less a $3.60 reserve for fees and slippage, leaves $21.40. Entry near $50.03 with the stop at $49.50 risks 53 cents a share: 40 shares. The order reserves 40 × $50.05 plus a $1.00 fee reserve.","Portfolio planner · sizing rule","10:10:00",[["Loss budget","$25.00"],["Cost reserve","$3.60"],["Risk per share","$0.53"],["Shares","40"],["Cash reserved","$2,003.00"]]],
  [24,6,"plan","Rule","Where the levels come from","The stop sits just under the morning low of 49.54. Target 1 is the typical 20-minute move after comparable events and target 2 is a strong one. The move usually fades after half an hour, so anything still open at 10:30 is closed.","Portfolio planner · plan v1","10:10:00",[["Stop $49.50","Under morning low 49.54"],["Target 1 $50.75","Median move, +1.4%"],["Target 2 $51.10","75th percentile, +2.1%"],["Time limit","10:30 ET"]]],
  [25,-1,"order","Broker","Order accepted","The gateway accepted a day limit order. Acceptance is not a fill: no shares are held yet.","Gateway · acknowledgement","10:11:02",[["Order","Buy 40 KITE"],["Limit","$50.05"],["Reference","ord-7f3a…a1"],["Held","0"]]],
  [26,-1,"order","Broker","Fill: 16 at $50.00","First partial fill. 24 shares remain working.","Gateway · execution report","10:12:18",[["Filled","16 @ $50.00"],["Working","24"],["Fee","$0.10"]]],
  [27,-1,"order","Broker","Fill: 24 at $50.05","Entry complete. Average price $50.03, basis $2,001.20.","Gateway · execution report","10:13:07",[["Filled","24 @ $50.05"],["Average","$50.03"],["Basis","$2,001.20"],["Fee","$0.10"]]],
  [28,7,"order","Broker","Stop confirmed for all 40 shares","The protective stop was acknowledged by the gateway and covers the whole position. No share is uncovered.","Gateway · acknowledgement","10:13:40",[["Held","40"],["Protected","40"],["Uncovered","0"]]],
  [29,7,"manage","Rule","Target 1 rule fired","The 10:19 candle closed at 50.76, above the 50.75 target. The plan says sell 25 shares. This is a rule, not a judgement.","Position monitor · exit rules","10:19:00",[["Close","50.76"],["Target 1","50.75"],["Action","Sell 25"]]],
  [30,-1,"manage","Broker","Fill: sold 25 at $50.80","The scale-out filled five cents better than the target. 15 shares remain.","Gateway · execution report","10:20:06",[["Filled","25 @ $50.80"],["Realized on these","+$19.25"],["Remaining","15"]]],
  [31,6,"manage","Rule","Why the stop moved to $50.60","After a scale-out the plan trails the stop 20 cents under the last close, and never below entry. Last close 50.80 less 0.20 is 50.60. The remaining 15 shares now close at a gain even if the stop is hit.","Portfolio planner · plan v2","10:20:10",[["Last close","50.80"],["Trail","0.20"],["New stop","$50.60"],["Worst case on 15","+$8.55"]]],
  [32,5,"manage","Check","The new stop is inside recent noise","The last two candles ranged from 50.59 to 50.83, which contains the new stop. Ordinary movement could trigger it. The Planner kept it because locking in a gain outweighs the chance of an early exit.","Challenger · objection, low severity","10:20:30",[["Last two candles","50.59 – 50.83"],["New stop","50.60"],["Outcome","Overruled"]]],
  [33,7,"manage","Feature","Momentum is fading","The 10:21 candle closed lower at 50.72 on 41,000 shares, less than half the previous minute. No new headline from the issuer. The position is held because the raised stop already protects it.","Position monitor · one-minute bars","10:21:00",[["Close","50.72 (prior 50.80)"],["Volume","41k (prior 96k)"],["New issuer news","None"]]],
  [34,7,"exit","Rule","Stop rule fired","The 10:22 candle closed at 50.59, one cent under the 50.60 stop. The plan says exit the remaining 15 shares.","Position monitor · exit rules","10:22:00",[["Close","50.59"],["Stop","50.60"],["Action","Sell 15"]]],
  [35,-1,"exit","Broker","Fill: sold 15 at $50.60","The position is flat. Four fills in total.","Gateway · execution report","10:23:04",[["Filled","15 @ $50.60"],["Held","0"]]],
  [36,8,"exit","Ledger","The receipt, rebuilt from the fills","Proceeds of $2,029.00 against a basis of $2,001.20 give a gross gain of $27.80. Four fills cost $0.40. Model spend of $0.84 and $0.16 of other allocated costs bring the net to $26.40.","Outcome reviewer · ledger","10:23:30",[["Proceeds","25 × 50.80 + 15 × 50.60 = $2,029.00"],["Basis","$2,001.20"],["Gross","+$27.80"],["Broker fees","−$0.40"],["Model + other","−$1.00"],["Net","+$26.40"]]],
  [37,8,"exit","Check","Forecast against outcome","The conservative forecast was $7.20. The trade made $27.80 before costs. Target 2 was never reached, and the exit came from the raised stop the Challenger had questioned. One good result does not validate the strategy; it is added to the sample.","Outcome reviewer · attribution","10:23:30",[["Forecast (lower bound)","$7.20"],["Realized gross","$27.80"],["Target 2 reached","No"],["Exit cause","Plan v2 stop"]]],
  [40,2,"tradable","Quote","Spread is 24 bp, over the 15 bp ceiling","In this snapshot the quote is too wide to enter without giving up most of the expected edge. The run stops here and no proposal is made.","Market data · level 1 quote","10:06:00",[["Spread","24 bp"],["Ceiling","15 bp"],["Result","Entry blocked"]]],
];

/** thoughtsFor's abstained line (the wide-spread session stops at the spread check) */
export const ABSTAIN_THOUGHT: [number, number, string] = [
  2,
  6,
  'The spread is 24 bp, well over the 15 bp ceiling. Entering here would hand most of the expected edge to the market, so I am stopping the run.',
];

/** EV_LINK: which evidence cards each tape row (by title) cites */
export const EV_LINK: Record<string, number[]> = {
  'Snapshot pinned': [10], 'Release verified': [11, 12, 13, 14], 'Spread checked': [15, 16, 17], 'Downside estimated': [18, 19],
  'Strategy selected': [20], 'Gap risk challenged': [21, 22], 'Plan v1 proposed': [23, 24], 'Entry submitted': [25],
  'Entry partially filled': [26], 'Entry completed': [27], 'Position under watch': [28], 'Target 1 reached': [29],
  'Target 1 filled': [30], 'Plan v2': [31], 'Tight stop challenged': [32], 'Momentum fading': [33], 'Stop triggered': [34],
  'Position closed': [35], 'Receipt reconciled': [36, 37], 'Entry blocked': [40],
};

/** [role, bar, text] */
export const THOUGHTS: [number, number, string][] = [
  [0,1,"Before anyone forms a view I freeze the inputs: one snapshot, one mandate revision, one set of agent profiles. If the data moves later, this run can still be replayed exactly."],
  [0,2,"Four names are in the universe. KITE has a fresh issuer event and the others do not, so News, Technical and Quant go after KITE first."],
  [1,3,"Three headlines arrived within a minute. That usually means one story repeated, not three confirmations. I am tracing each one back to where it started."],
  [1,4,"All three resolve to a single issuer release at 09:58, so I count it once. It is new: nothing similar from Kite in the last 30 days."],
  [2,5,"A good story is not enough. I am checking whether KITE can actually be bought near the quoted price without moving it."],
  [2,6,"The spread is 8 bp against a 15 bp ceiling and volume is 2.6 times normal, with higher lows since 10:02. It is tradable."],
  [3,6,"I want to know what similar guidance raises did over the next half hour after costs, and how bad the bad cases were."],
  [3,7,"There are 212 comparable events. I do not trust the average, so I use its 90% lower bound: $7.20 per $2,000. The worst 5% average a $36 loss."],
  [4,7,"Three strategies could apply. I score each the same way: conservative payoff, minus a tenth of the tail loss, per dollar at work."],
  [4,8,"Event continuation v3 scores 18 bp, Range breakout v2 scores 6 bp and Trend following v4 is negative. The gap is wide, so I am not torn."],
  [5,8,"My job is to break this before the market does. I am given the evidence before I see the recommendation, so I am not anchored by it."],
  [5,9,"The news holds up. The weak point is the stop: it is a trigger, not a guarantee. In 9 of 212 past cases price gapped straight through it."],
  [6,9,"I size from the loss you allow, not from conviction. Your $25 limit, less a cost reserve, divided by the risk per share, gives 40 shares."],
  [6,10,"Stop under the morning low at $49.50, first target at the typical move, second at a strong one, out by 10:30. It fits every limit, so I am asking you."],
  [0,10,"Research is complete and inside budget: $0.67 of $0.84. The decision is yours now, so every agent waits until you answer."],
  [-1,11,"Order accepted with a unique reference. I report the acknowledgement and each fill as separate facts, never as one summary."],
  [7,14,"All 40 shares are filled and the stop is confirmed at the gateway for all 40. Nothing is uncovered."],
  [7,15,"I compare every close with the plan. I only wake the others if a rule fires or the story changes."],
  [7,19,"The close is 50.76, above the 50.75 target. That is a rule, not a judgement: sell 25."],
  [6,20,"Target 1 filled. After a scale-out the rule is to trail the stop 20 cents under the last close: $50.60. The remaining 15 shares can no longer lose money."],
  [5,20,"I do not like the new stop. 50.60 is inside the last two candles. I am on record, though locking in a gain is a fair reason to overrule me."],
  [7,21,"The last close was lower on less than half the volume, with no new headline. I hold, because the raised stop already protects the gain."],
  [7,22,"50.59 closed under the 50.60 stop. The rule fires: exit the last 15."],
  [8,23,"I rebuild the result from the fills, not from anyone’s summary: $27.80 gross, 40 cents of fees, $1.00 of model and other costs. Net $26.40."],
];
