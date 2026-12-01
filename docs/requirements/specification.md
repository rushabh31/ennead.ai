Agent Trading Desk — Product and technical specificationSkip to specification
Agent Trading Desk

Product and technical specification

# Agent Trading Desk
A multi-agent desk for finding opportunities, testing strategies and executing trades under a user-defined mandate.
Design edition 1.130 November 2026Local and global deployment
Implementation guideArchitectureTrade exampleAgent RoomDocker package

01

## Product and operating model
Build a trading desk for investors who want to delegate research, bound how much money a strategy can use, and reconstruct every decision. Its unit of work is a mandate. A mandate binds one account, environment, capital allocation, instrument universe, trading window, risk policy, model budget and authority to act. A user can run several mandates against an account. The account risk engine sees their combined exposure.
Product objective. Find eligible trades with positive estimated net value under a stated risk budget. A profitable outcome cannot be guaranteed. The desk returns no trade when the evidence is weak, the position would be too large for the available liquidity, the cost exceeds the edge, or a control fails. A stop order can fill well beyond its trigger. Show that possibility in dollars before activation. Investor guidance on returns · SEC stop order bulletin

### Release scope and authority

| Mode | Money and data | Who can act | Output visible to the user | 
| Historical replay | Recorded, time-ordered data and a seeded fill model | Deterministic simulator | Reproducible event log, hypothetical fills, assumptions | 
| Paper | Synthetic cash, local simulator or broker paper account | Approved paper strategies | Open risk, simulated P&L, paper execution source | 
| Live with approval | User-linked and eligible brokerage account | User approves a time-limited proposal; gateway submits | Exact order terms, adverse scenario, broker status | 
| Live under mandate | Same account, separate explicit authorization | Gateway acts within an expiring, revocable mandate where permitted | Every order, remaining authority, prominent pause control | 
Start with regular-session, long-only, cash-funded US-listed liquid equities and ETFs, one settlement currency and whole shares. This gives the team an attainable first live certification. Instrument identifiers, money types, calendars, settlement, asset permissions and adapter interfaces support expansion. Short positions require borrow and recall handling. Options require contract multipliers, exercise, assignment, spread-leg risk and expiry handling. Futures need variation margin and expiry. Crypto needs 24/7 sessions, precision, custody and venue-specific liquidity. Each asset enters live independently after certification.
Individuals control their own mandates. Workspace owners configure integrations. Researchers propose immutable strategy versions. Approvers accept releases. Operators can freeze a cell or connector and inspect redacted health data. Support staff see account data only via audited, time-bound access. A developer can publish a strategy package to a private workspace without gaining access to its users’ credentials.

### User journey and acceptance
- Start in Paper, select a replay fixture or connect a paper broker, choose a currency and define an allocation. A preview explains the difference between allocated funds, reserved cash, buying power and estimated risk.
- Set loss limits and choose strategies. See the historical sample, time horizon, data vintage, eligible markets, expected costs and known failure conditions for each version.
- Configure the agent team, test the chosen provider mappings against a fixture, review the estimated maximum spend, then activate the mandate.
- Open Opportunities to see candidates first and strategies within each candidate. Inspect unmet conditions, expiry and the reason a runner-up lost. Open Agent Room at any point.
- Approve, decline or let a previously authorized mandate act. Track partial fills and remaining protection. On close, review the decision receipt and reconcile to broker activity.
- Evaluate all outcomes over time. A research change creates a challenger version and a fresh evaluation. The user controls which certified versions their mandate may use.
Success measures. Measure net performance against a predeclared risk-matched benchmark, drawdown, tail loss, turnover, abstention rate, calibration, fill quality and cost per resolved opportunity. Also track conflicting mandates, duplicate economic orders, unreconciled fills, missing receipts and time to stop new submissions. A high win rate alone earns no release credit.

02

## Architecture and runtime
Use Rust for the market-data normalizer, streaming feature engine, risk engine, account sequencer, broker gateways, deterministic strategy runtime and simulator. Fixed-point arithmetic, ownership of account state and predictable memory lifetimes suit a service with strict latency and audit requirements. Use TypeScript and React for the responsive desk, Python for the agent graph and offline research, and SQL for authoritative books and constraints. Execution has no dependency on model availability. End-to-end order latency also depends on the network, broker and market.

Research planeLicensed feeds → as-of snapshots → numeric screenAgent graph → evidence and ranked proposals
Account cellMandate + proposal → risk and reservationOrder journal → broker gateway ↔ brokerFills → ledger → continuous reconciliation
Experience and operationsDesk ↔ authenticated API → account home cellSequenced events → Agent Room and receiptsAudit archive • costs • quality evaluations

| Component and owner | Inputs → outputs | Failure boundary | 
| Edge and account directory | Session, tenant and account → authorized routing token with home cell and epoch | Serves cached public content. Trading requires valid routing and authority. | 
| Market plane | Licensed streams, news, corporate actions → sequenced events and immutable snapshots | Marks gaps and feed age; invalidates affected features. | 
| Research scheduler and workers | Snapshot + published strategy set → shortlist, scored pairs, evidence bundle | Shared research scales by instrument, horizon and entitlement cohort. | 
| Agent service and model gateway | Bounded tasks → typed findings, provenance, usage | Outage stops new dependent proposals. Existing protections run independently. | 
| Account core and gateway | Signed proposal, approvals and current balances → reservation, durable intent and broker request | Single active writer per broker account and environment. | 
| Ledger and reconciler | Broker acknowledgments, fills, fees and statements → journals and breaks | Records conflicting facts, suspends affected authority, preserves history. | 
| Read services | Ordered domain events → positions, timelines, receipts and alerts | Views can lag. Show their watermark. Execution reads authoritative state. | 
| Control plane | Identity, feature flags, broker/model certification and releases → signed policy bundles | Cells retain last valid policy until expiry; revocations use a priority path. | 

### Code and deployment boundaries
A Cargo workspace contains `domain` (typed identifiers, money and domain events), `market`, `features`, `strategy`, `risk`, `execution`, `brokers`, `ledger`, `sim` and `api`. Domain functions consume explicit time, market snapshot and configuration. Avoid wall-clock reads or network calls inside reducers. Use bounded channels, backpressure, preallocated buffers in measured hot loops and checked integer arithmetic. Use a decimal scale and currency per instrument or cash leg. Reject rounding that makes a protective or entry price invalid. Floats are acceptable for research with finite-value checks and versioned numerical tolerances.
External clients use versioned REST and server-sent events (SSE). Internal services use versioned Protobuf over gRPC, with decimal strings or scaled integers at boundaries. Breaking changes require a new major schema. Emit UTC event time, ingestion time, correlation ID, causation ID, tenant, environment, schema version and producer sequence. Deduplicate by publisher and event identity. A retry can repeat a delivery.
Deploy the local Rust modules in one binary with API, worker and gateway subcommands. Split binaries by measured bottlenecks in hosted cells. The Python worker submits a typed proposal through a narrow endpoint. It has neither a broker token nor write access to account balances. Production plugins run outside the core process, with resource quotas and an explicit, versioned contract.

03

## Data and point in time features
Use a security master with instrument ID, venue, currency, symbol aliases and effective dates. Preserve both the listed ticker and the canonical ID. Join exchange calendars, holidays, halts, auction phases, splits, dividends and delistings. A duplicate ticker across venues resolves only with an explicit venue and effective date.

| Stream | Fields and checks | Consequence for decisions | 
| Trades, quotes and bars | Source sequence, venue time, observed time, bid/ask, size, condition codes and correction reference | Detect gaps, crossed markets, stale quotes and late bars. Use executable-side quotes for sizing. | 
| News, filings and events | Publisher, canonical document or accession ID, publish/first-seen times, revision ID, source rights, entity mapping | Deduplicate syndication, track retractions, quarantine ambiguous tickers, distinguish confirmed events from commentary. | 
| Estimates and fundamentals | Fiscal period, as-of availability, issuer mapping, consensus vintage, release time | Compute a surprise using the last eligible pre-release consensus. Missing vintage excludes the event strategy. | 
| Account and broker events | Broker ID, client ID, fill ID, quantity, price, currency, fees, broker time, observed time | Drive accounting and isolation of external/manual trades. Market quotes never imply a fill. | 
Store the raw payload or permitted digest, vendor ID, decoding schema and rights tag before normalization. Maintain valid time and knowledge time. A replay at 10:05 may only retrieve records the desk had received by 10:05. Corrected data produces a new version. Split-adjusted returns feed research. Unadjusted executable prices and actual lot changes feed orders and books. Record the mapping between them.
Build all features from immutable windows using one production implementation shared by replay. Examples include volatility, ATR, spread in basis points, dollar volume, trend slope, relative strength and event surprise. Attach lookback, window end, required warmup, revision and quality flags. Do not forward-fill prices across halts to claim executable liquidity. Refresh event-driven features on new evidence, and cancel proposals when a revision changes their premise.
Licensing follows the datum. Model access, display, derived-data use, archival replay and downstream redistribution need entitlement checks. Cache research only for a compatible license, geography, model-data policy, strategy version and information timestamp. At a billion users, a globally cached unlicensed news summary could invalidate the deployment model. When full text cannot be retained, store permitted metadata, a hash and derived facts with a replay completeness flag.

04

## Agent harness and memory
Use a LangGraph StateGraph with a PostgreSQL checkpointer for the reference research implementation. Give every opportunity its own thread ID and immutable configuration. A durable job table leases pending work, handles wake-ups and resumes from checkpoints. A graph checkpoint describes research progress. The execution journal independently determines whether any broker effect occurred. Current harness designs support checkpointed state, resumable human decisions and structured traces. LangGraph persistence · OpenAI Agents SDK human approval · Anthropic harness research

| Role | Allowed evidence and tools | Typed handoff | 
| Coordinator | Mandate summary, graph manifest, budgets, feature and registry readers | Work plan with deadlines, required evidence types and dependency IDs | 
| News analyst | Approved news and filing retrieval, entity resolution, chronology | Event claim, evidence IDs, first-seen time, novelty and contradiction flags | 
| Technical analyst | Versioned feature service and market-quality flags | Indicator values, horizon and invalidation level with computation IDs | 
| Quant researcher | Registered statistical models, validation reports, scenario evaluator | Gross payoff distribution, sample support, calibration and cost sensitivity | 
| Strategy selector | Registry and score service, current capability set | Ordered strategy versions, runner-up deltas, reasons for exclusions | 
| Challenger | Independent evidence pack, stress tool and counterexamples | Stale data, weak sample, regime break, correlated exposures, dissent severity | 
| Portfolio planner | Read-only capital snapshot, approved sizing and cost estimator | Typed proposal with expiry, price envelope, sizing inputs and citations | 
| Position monitor | Pinned strategy, fills, corporate actions and registered exit rules | Explain current state or request a new constrained action; automatic protective rules run in Rust | 
| Outcome reviewer | Reconciled fills, usage ledger and frozen decision snapshot | Review with cause hypotheses, forecast error and candidate research ticket | 

### One bounded decision loop
- Trigger and freeze. An event, scheduled bar close or watch condition creates a unique key for instrument, horizon, strategy universe, as-of snapshot and mandate revision. Fetch only authorized inputs. Duplicate triggers attach to the existing run.
- Plan and fan out. The orchestrator schedules three evidence workers concurrently. Numeric screening happens before any model call. Fresh equivalent evidence can be reused with its original provenance. Compute the joint cost reservation before dispatching parallel calls.
- Join on evidence. Validate typed results against JSON Schema and verify source IDs and numbers against tools. Required branches must resolve. An optional branch can expire with a recorded missing-data reason. Analysts cannot spawn additional roles on their own.
- Challenge and revise. The challenger receives the proposal and an independent evidence slice. A material objection opens one targeted evidence request. The planner may revise once. Unresolved hard contradictions, stale snapshots or budget exhaustion end the run with a reason.
- Decide. The numeric ranker determines eligibility and ordering. The planner explains the result and proposes exact terms. Schema failure gets at most one repair within the same budget. Invalid terms abstain. No model consensus can overrule a policy veto.
- Interrupt and resume. Approval-required runs suspend with a proposal digest and expiry. On resume, revalidate price, account revision, active authority, caps and strategy eligibility. Changed terms require a fresh proposal. Replayed research never resends an order.
- Observe and settle. Fill events create or resize a position monitor. Scheduled events or evidence changes trigger reevaluation. Settlement closes the receipt and releases unused reservations. A later correction creates an auditable adjustment.
Example research envelope per opportunity: up to 8 model calls, 2 evidence rounds, 6 concurrent read tools, 45 seconds and $0.40 incremental model spend. These are tunable paper defaults. Event-level research may be shared and separate monitoring runs have their own budgets. Expired alpha stops the run sooner. Capture `run_id, node_id, attempt, parent_ids, input_hash, result_ref, lease_epoch, deadline, reserved_cost, actual_cost`. Checkpoint before awaiting external work and after committing its result. Deduplicate results by logical invocation, track every billable attempt and use a transactional outbox for the next task.

### Context, knowledge and memory

| Store | Contents and retrieval | Write and lifetime policy | 
| Working state | Current thread, typed findings, missing facts and budget | Checkpointer, bounded to run lifetime plus audit policy; compact old turns into sourced facts. | 
| Mandate memory | User-approved preferences, loss limits, permitted symbols, autonomy and active revisions | Only explicit user/admin changes. Retrieval pins signed policy, never an inferred preference. | 
| Episodic memory | Decisions, abstentions, failures, fills, outcomes, adverse moves | Append-only events scoped by account and environment. Retrieval filters out future outcomes. | 
| Research knowledge | Strategy documents, paper references, validation reports, feature definitions | Versioned publication with reviewer, effective interval, audience and provenance. | 
| Semantic retrieval | Optional vector index over permitted excerpts, joined to canonical records | Filter on tenant, license, mode and time before retrieval; tombstone on deletion, rebuild from source. | 
A context builder first reserves output capacity and the required safety/mandate fields, then inserts the frozen market snapshot, retrieved strategy version, evidence and selected episodes. Rank by relevance, freshness and trust. Budget input tokens by role. Log included and excluded source IDs, embedding model and prompt digest. Critical fields that will not fit cause a structured failure. Summaries retain evidence links and are dropped when the original is retracted.
Prompts have immutable versions, schema, owner, allowed tools, examples and a regression fixture. Distinguish trusted policy from quoted market content. A headline or MCP payload is data and cannot grant permissions. External text never becomes executable strategy code. User-visible traces contain concise decision summaries, verified features, tool events and dissent. Private internal model reasoning is excluded from storage and display; account identifiers, tokens and licensed text are redacted at ingestion.

05

## Candidate discovery and strategy ranking
Stage 1 finds instruments. Build the eligible universe from market session, entitlements, corporate-action quality, permitted assets, minimum liquidity, executable spread, permitted direction and account restrictions. For each remaining instrument compute a low-cost upper bound on feasible edge at the user's size and horizon using certified numeric models. Order the shortlist by estimated conservative net edge, then liquidity, then stable instrument ID. Return top K, retain the cutoff and sample a portion of excluded candidates offline to measure screening recall. A popular headline can trigger research. It cannot supply a probability of profit.
Stage 2 ranks instrument–strategy pairs. Enumerate registered compatible strategy versions for each shortlisted instrument. A strategy defines its own signal, horizon, exit policy, eligible regime and required data. Use a locked out-of-sample conditional forecast for that strategy, sized provisionally against this account. Rescore after the final size and price change. Rerank candidates by their best eligible pair. Capacity consumption, crowding and portfolio correlation can reverse the preliminary order.
For each pair, estimate the distribution of trade P&L in account currency over the declared horizon, including the probabilities of no fill, partial fill, expiry, win, loss and a gap. Use historical out-of-sample conditional outcomes or a documented scenario model. Show sample size, effective independent sample and as-of dates. Calibrate probabilities on a separate time window and monitor reliability by regime. Suppress probability estimates when calibration support is inadequate.
```
EV_net(q) = sum_s P(s) × [gross_payoff_s(q) − execution_cost_s(q)]
            − expected_incremental_research_and_monitoring_cost(q)
L(q)      = one-sided lower confidence bound on the mean net payoff
score(q)  = [L(q) − λ × ES95_loss(q)] / reserved_capital(q)

```

ES95_loss is the positive mean loss in the worst 5% of simulated net outcomes. Estimate L by a time-block bootstrap over out-of-sample observations, refitting the estimator when appropriate. The confidence level, block length, horizon and λ are fixed in the validated scoring policy. L is a bound on a mean, not a lower bound on the next trade. Include spread, slippage, impact, explicit fees, borrow or funding when applicable. A fill-based payoff already includes its fill-price effects, so charge each cost once. Previously spent research is sunk for the next decision and remains on the account cost statement.
Compare like horizons in each sleeve. Cross-horizon selection requires a separate validated allocation policy, risk budget and capital-time treatment. Use L > 0, score > 0, stress limits, model support, an executable quote and strategy capacity as hard gates. Break ties by lower tail loss, lower incremental cost and immutable strategy ID. Retain rejected alternatives and precise rejection codes. If none qualify, record the strongest rejection and next reevaluation condition.

### Worked opportunity and trade receipt
All symbols, numbers and estimates below are synthetic. At one decision time, the coarse screen ranks instrument A first, B second and C third. C fails the live spread check. For illustration, all surviving pairs use the same horizon, reserved capital of $2,000 for comparative scoring and λ = 0.10. Reservation at submission uses the actual order envelope.

| Instrument and strategy | Net mean estimate | Lower bound L | Tail loss ES95 | Score | Decision | 
| A · event continuation v3 | $12.80 | $7.20 | $36.00 | 18 bp | First eligible pair | 
| B · breakout v2 | $9.10 | $4.20 | $30.00 | 6 bp | Second | 
| A · trend v4 | $8.60 | $2.80 | $32.00 | −2 bp | Tail penalty consumes edge | 
| C · event continuation v3 | — | — | — | — | Spread exceeds mandate | 
The event strategy wins because its lower-bound estimate still covers the selected tail penalty at the user's size. It may still lose money. If the quote expires during approval, freeze the original receipt, run the checks on a fresh snapshot and show any revised terms. The example mandate sets the independent gap-stress ceiling at $55.
Sizing. Allocation $2,050, protective trigger $49.50, entry limit $50.05, estimated adverse execution and fees $0.07/share. Planned loss allowance $25. Risk sizing gives floor($25 / $0.62) = 40 shares. Cash with a $1 fee reserve allows floor($2,049 / $50.05) = 40. Liquidity and exposure caps in this example permit 40. Reserve $2,003 including fees. The stress scenario of an exit at $48.90 is shown separately and must fit the user's gap/stress limit.

| Ledger event | Quantity and price | Result | 
| Entry fills | 16 at $50.00, then 24 at $50.05 | Basis $2,001.20, average $50.03 | 
| Exit fills | 25 at $50.80, then 15 at $50.60 | Proceeds $2,029.00 | 
| Gross realized | Proceeds less basis | +$27.80 | 
| Explicit broker fees | Across entry and exit | −$0.40 | 
| LLM usage | $0.72 direct and $0.12 allocated shared research | −$0.84 | 
| Other attributable compute/data | Allocation policy version 1 | −$0.16 | 
| Net strategy contribution | Before investor taxes | +$26.40 | 
With the same entries and 40 shares exiting at $48.90, the net under the same fees and costs is −$46.60. Both outcomes reference the same pretrade evidence. Neither changes the original forecast. Paper receipts carry a permanent simulation label.

06

## Strategy registry and validation
A strategy is an executable, immutable package with a human-readable card. The library exposes search, tags, regime and horizon filters, approved brokers, evidence, code digest, owner, configuration bounds, status, live capacity and the version each open position uses. Users can compare two versions on the same dataset and inspect the decision diff for an individual trade.

| Research starting point | Mechanism to test | Preconditions and failure tests | 
| Time-series momentum | Estimate a directional signal from past excess returns, scale by trailing volatility and rebalance on a declared schedule. | Original research studied liquid futures and forwards. A long-only ETF adaptation requires its own calibration, cost model and out-of-sample evidence. Original research | 
| Pairs relative value | Form pairs with a training-only distance metric, enter on spread divergence, close on convergence, structural break or time stop. | Both legs require compatible execution and borrow. Stress one-sided fills and a broken relationship. Research-only in the initial cash account. Gatev and colleagues | 
| Earnings event drift | Standardize unexpected earnings against point-in-time estimates. Condition on release timing, liquidity and turnover. | Require licensed vintage consensus and a confirmed release. Test news revisions, gap risk and transaction costs. Bhushan on drift and trading costs | 
| Technical breakout baseline | Close above a trailing high, predeclared volume confirmation, ATR-based invalidation and timed exit. | Experimental control. Test false breakouts, opening auctions and regime changes. No claim of validated profitability. | 
The release manifest contains strategy UUID, semantic version, content digest, source commit, build toolchain, feature dependencies, instrument class, entry/exit DSL, parameter schema and bounds, warmup, session rules, cost assumptions, position sizing, sizing ceiling, dependencies, training/validation windows, calibration artifact, monitoring rules, capacity curve, reviewer and signature. Use a restricted DSL or signed, fuel-limited WebAssembly module with deterministic host functions. Plugins receive read-only features, explicit clock and seed. Their only output is a typed signal, desired position or exit request.
Promotion path. Draft → reproducible backtest → locked holdout → shadow → forward paper → capital-capped live canary → approved. Quarantine is reachable from every active stage. A version change forks the record. Bind an open position to its original exit rules unless an authorized migration records the old and new rules, rationale and refreshed protection. Emergency policy can tighten or suspend risk independently.
Research protocol. Pre-register hypothesis, universe, benchmark, primary metric, horizon, parameter search and stop criteria. Include delisted instruments and point-in-time constituents. Fit, calibrate and validate in chronological walk-forward blocks. Purge overlapping forward labels and embargo boundaries. Hold a final untouched period. Reopening it consumes the holdout and requires new prospective evidence. Track the entire experiment family and apply an explicit multiple-testing correction such as a familywise bootstrap or deflated Sharpe analysis. Run latency, liquidity, cost, dividend, fill and adverse-regime sensitivities. Use a venue-specific simulator with delayed inputs and seeded fills.
Independent gates. Require reproducibility, no time leakage, correct fee economics, positive preregistered lower-bound net estimate, tail loss within approved budget and sufficiently precise estimates from independent observations. Report confidence intervals for return, drawdown and fill rate. A reviewer approves the minimum sample/power and canary budget in advance for the particular horizon. Monthly strategies cannot clear validation by accumulating intraday ticks. Compare deterministic-only, single-agent and full-team variants on identical opportunities after costs. Disable a role when its incremental contribution fails its acceptance criterion.
Learning after trading. Store winners, losers, break-evens, skipped trades, unfilled intents and failed attempts. Attribute outcome to the selected registry version and retain the runner-up slate. Compute post-trade excursions, forecast error, realized slippage, time in trade and exit reason. Score counterfactual alternatives only in a separately labeled simulation. A review agent may open a research ticket. Live parameters change only through the versioned promotion path. Drift in calibration, realized costs, missing feeds, capacity or losses can quarantine new entries while the monitor services open risk.

07

## Mandates and deterministic risk
The risk editor separates the dollar amount the user allocates, the amount they plan to risk on a trade, broker margin/borrowing permissions, and portfolio loss tolerances. Use descriptive labels and units. A user entering “loss margin” must select a meaning. The preview states exactly what event freezes new entries, when limits reset and what can exceed a planned exit loss.

| Control group | UI fields | Enforcement | 
| Capital | Allocated cash, settlement currency, reserved fee buffer, max active positions, allowed symbols | Per-mandate allocation and aggregate account buying power; external/manual orders consume capacity. | 
| Planned loss | $ or % per position, stop type, trigger reference, protective limit offset, trailing distance | Normalize % to a pinned basis, apply tick and lot rounding, show estimated fill and gap loss. | 
| Portfolio limits | Gross/net exposure, issuer/sector concentration, correlated sleeves, overnight exposure, leverage cap | Worst-case pending + filled exposure; test both new order and portfolio under stress. | 
| Loss circuit breakers | Daily realized plus marked loss, drawdown from flow-adjusted high-water mark, consecutive-loss cooldown | Fixed market timezone/session and documented cash-flow treatment. Breach latches until authorized reset. | 
| Execution quality | Spread, participation, slippage and price collars, quote age, trading windows, allowed order types | Reject stale/unsupported inputs, stale approval, halted instrument or expired signal. | 
| Operating cost and authority | Per-call/run/day model budgets, max orders/day, approved strategies, mode, expiry, notification routes | Hierarchy of platform, jurisdiction, broker, account and user limits, enforcing the tightest applicable bound. | 
For a long order, compute quantity as the minimum of the cash, planned-loss, liquidity, concentration and portfolio-stress maxima, rounded down to a legal lot. Planned loss per share uses the worst permitted entry, stop level and modeled adverse execution. Reject zero size or invalid stop placement. Test a separate adverse gap scenario and liquidity under wider spreads. Explicit fees must be covered at worst permitted fill. If the user requests a hard principal-at-risk cap in a cash long-only mandate, also constrain full notional plus costs to that amount. A stop alone cannot implement such a cap.
Pretrade transaction. Lock the active account state and enforce a fencing epoch. Re-read active mandate version, frozen proposal hash, approval validity, position, pending reservations, cash and broker snapshot age. Derive legal quantity and maximum price, reserve cash and risk, insert intent and outbox command, then commit. Serializability failures retry the transaction before any network call. The gateway rechecks revocation, expiry and price conditions immediately before submitting. If the account is maintained elsewhere, fresh broker state is required and the venue has final say on available buying power.
Monitoring. On fills, resize protection to the confirmed quantity and reconcile working exit orders. Prefer certified broker-native brackets/OCO where semantics match. A strategy that requires native protection is ineligible if the venue lacks it. A separately certified synthetic stop needs an independently monitored always-on watcher, connectivity status, degradation policy and explicit consent. On a local machine, sleep or power loss can interrupt a watcher. Do not label an unacknowledged stop as protected. Reconcile manual position reductions before issuing any exit that could open an unintended short.
Pause, cancel and flatten are distinct. Pause blocks new exposure and maintains authorized protection. Cancel targets specific working orders and waits for broker acknowledgments. Flatten submits a separately authorized, risk-reducing liquidation plan after reconciling current quantities. Halts, closed markets, partial fills and ambiguous submits can delay flattening. Display sent, acknowledged, partially executed and remaining exposure individually. A kill switch cannot recall a request already in flight.

08

## Broker gateways and order lifecycle

| Connection | First integration | Certification boundary | 
| Local paper exchange | Seeded simulated market, configurable latency, spread, partial fills, fees and adverse fills | Fully offline with fixture. Mark simulation method, feed and fill assumptions. | 
| Alpaca paper | Trading API against paper endpoint with separate paper credentials and trade updates | Compare quote/fill behavior against paper docs. Paper excludes some real-world effects including market impact. Paper trading | 
| Alpaca live | Personal installation with user-owned credentials, or authorized delegated access for linked accounts | Dedicated live secret and gateway allowlist. Verify order support, account, region, data entitlements and limits. OAuth · Orders | 
| Alpaca embedded brokerage | Separate commercial integration when the platform opens/manages end-user brokerage accounts | Contract, onboarding responsibility, identity checks and statements differ from linking an existing account. Broker API | 
| Robinhood external agent | Official trading MCP at `https://agent.robinhood.com/mcp/trading`; user completes Robinhood onboarding and funds a dedicated MCP account | Robinhood documents supported clients and localhost, and directs other platforms to support. Confirm hosted distribution, scopes, order lookup and limits with Robinhood before rollout. Internal paper simulator covers this adapter until a broker sandbox is verified. External-agent onboarding | 
| Additional APIs | Adapter SDK for REST, streaming, FIX or MCP, plus conformance harness and sandbox fixtures | Discover capabilities per broker, account, asset and session. Publish support status as proposed, paper-tested, live-certified, degraded or withdrawn. | 
Robinhood documents potentially broad read visibility across the user's accounts, with trade writes restricted to the designated account. Strip unrelated holdings, identifiers and history before context construction. Keep MCP authentication in a dedicated gateway. Pin the certified server identity, allowed tools and schema fingerprints. At connection, negotiate protocol, list tools, verify schemas, run a read-only account probe and validate scope. Tool changes invalidate affected certification. External AI clients may submit proposals through the desk's scoped interface. An external client independently connected to Robinhood is outside the desk's prevention boundary; detect those trades through reconciliation. Robinhood access and risks

### Adapter contract
`capabilities(account, environment, instrument, session)` returns supported sides, fractional increments, time-in-force, preview, replace, brackets/OCO, reduce-only semantics, idempotency, fill streams, history lookback, rate limits and credential expiry. Unsupported operations produce typed rejections. A strategy needing a bracket cannot silently degrade to two unrelated orders.
`read_account, list_positions, list_open_orders, get_order, list_fills(cursor), preview, submit, cancel, replace, subscribe_events, reconcile` use typed request/response envelopes. Optional functions advertise capability and exact semantics. A normalized error distinguishes rejected, throttled, auth-expired, retryable-read and unknown-write. Preserve native status, identifiers and receipt digest. A polling adapter supplies bounded polling cadence and expected reconciliation delay. Paper and live use separate account namespaces, endpoints, credentials, queues and ledgers.

### Order state and external effects
Proposed → risk accepted and reserved → ready → submitting → acknowledged → partially filled → filled. Early terminal states include rejected, expired and canceled. Track cancel-pending, replace-pending and submission-unknown as first-class states. An order can be canceled with a nonzero filled quantity. Keep cumulative quantity, leaves, individual executions and corrections separately. A fill arriving before its acknowledgment creates a placeholder linked to the intent; a late acknowledgment cannot rewind it.
Write the client order ID before the network call. A timeout after send marks unknown. Query by broker/client ID, open orders and executions before any retry. Resubmit with the same key only when the adapter's verified idempotency contract makes it safe. Where correlation is ambiguous, hold the reservation, freeze overlapping actions and escalate to reconciliation. Never re-route an unknown live order to a second broker. A canceled request racing a fill must book the fill and reduce only the unfilled remainder. Replacements link to their parent; reserve worst-case overlapping exposure unless atomic replacement is verified.
Reconciliation cadence. Use live updates for immediate state, a configurable periodic account sweep (example 30 seconds subject to broker quotas), a full sweep on reconnect, and an end-of-session statement comparison. Journal manual trades, corrections, busts, fees, splits, transfers and corporate actions explicitly. Severity derives from cash/position/order divergence, magnitude and age. Only resume new exposure after the book balances, the gateway has fenced any old owner and the discrepancy has a disposition.

09

## Model gateway and per agent settings
Agent Studio shows a row for each role and a side panel for its effective configuration. Users can override a workspace default per role and per environment. Store a draft, test it with a fixed evidence bundle, preview cost and latency, compare with the published version, then publish. Active runs retain their pinned revision. Emergency disable and credential revocation take effect immediately.

| Provider | Adapter behavior and visible controls | Validation requirement | 
| OpenAI | Responses API, model ID or supported snapshot, reasoning effort, output ceiling, tool and structured-output capabilities | Check supported effort values for that model. Meter billed usage and reasoning detail without counting output twice. Reasoning guide | 
| Anthropic | Messages API, adaptive thinking/effort or explicit thinking tokens on compatible models, output and cache controls | Model capability registry selects legal combinations. Manual token budgets are unavailable on some newer models. Thinking guide | 
| Google | Gemini adapter with selected API surface, model-specific thinking level or token budget, output cap and structured schema | Pin API version and model, validate supported units, preserve provider-required continuation state privately. Gemini thinking | 
| OpenRouter | Model identifier plus upstream allowlist, privacy policy, approved routing/fallback behavior and supported reasoning controls | Record actual upstream and resolved model where available. Reserve using the most expensive eligible route; block a route with unknown privacy guarantees. Reasoning tokens | 
| Ollama | Approved local endpoint, model tag/digest, context window, concurrency and model-specific thinking toggle/level | Probe installed model and capabilities. Attribute inference time, hardware or power costs separately from provider token invoices. Ollama thinking | 
| Groq | Groq inference endpoint, exact model, supported reasoning effort and output controls | Validate allowed effort values per model and handle rate limits. Groq reasoning | 
| Custom provider | Registered adapter exposes discovery, validation, invocation, streaming, cancellation and usage normalization | “OpenAI-compatible” enables protocol testing. Publish capabilities only after schema, cancellation, usage and data-policy checks. | 
Controls include provider, private credential reference, model/revision, endpoint region, context and output limits, supported reasoning controls, temperature/top-p where legal, tool list, timeout, max attempts, concurrency, per-run/day dollar caps, caching, retention policy, retrieval scopes and fallback chain. Render disabled controls with the reason. An effort level is a provider hint. For a hard dollar cap, reserve worst-case billable input, output, cache writes and tool charges across concurrent calls. Disallow paid routes without a defensible bound under a hard cap.
Routing order. Resolve platform and residency restrictions → workspace allowlist → account budget → role override → capability match → provider admission. Retries and fallbacks consume the same parent budget. Fallback is explicit and can change research quality. Require a passed role-evaluation suite, matching data policy, estimated price below remaining reserve and the user's authorization for that route. On an ambiguous billable timeout, keep the cost reserved until reconciliation. Surface the actual route, settings and any fallback in the run receipt.
```
{
  "role": "challenger",
  "environment": "paper",
  "revision": 7,
  "provider": "openai",
  "model_ref": "catalog:workspace/challenger-tested-revision",
  "reasoning": {"kind": "effort", "value": "medium"},
  "limits": {"max_output_tokens": 1800, "timeout_ms": 9000, "max_attempts": 1},
  "budget": {"currency": "USD", "max_call": "0.08", "max_day": "3.00"},
  "tools": ["evidence.read", "scenario.evaluate"],
  "prompt_ref": "challenger@4",
  "secret_ref": "vault:workspace/research",
  "fallback_routes": []
}

```

The model reference above is an illustrative internal alias. The resolved upstream model and settings become immutable run metadata. A model catalog refresh quarantines removed models, runs contract fixtures against changes and prompts the user to select a replacement when their route becomes ineligible. Egress policy and retention checks apply even when a provider silently changes its upstream.

10

## Screens and interaction design
Use a workspace shell with account and environment always visible. Desktop navigation has Desk, Opportunities, Agent Room, Positions & Orders, Strategies, Performance and Settings. A secondary context selector narrows to one mandate. The top bar shows market session, data age, available allocation, pending approvals and connection health. Paper and Live use text, icons and distinct styling on every actionable surface. Switching mode opens the corresponding account context and clears any unfinished order draft.

| Surface | Information architecture | Primary interaction and edge states | 
| Desk | Equity, available/reserved cash, realized/unrealized net, daily loss headroom, stale-data status; active mandates below | Create a mandate, inspect loss attribution, pause new exposure. With no account connected, launch a fixture replay. | 
| Mandate builder | Account/mode → capital and loss controls → strategy and model budget → authority and review | Inline units and cross-field validation. Summary shows fees, loss at stop, gap scenario, protective-order support, period reset and expiry. | 
| Opportunities | Candidate list ranked first, nested strategies ranked within each instrument | Click any score to see inputs, units, time, alternatives and hard exclusions. Filter no-trade decisions. Show last evaluation and next trigger. | 
| Agent Room | Run header, role swimlanes, dependency timeline, evidence inspector and usage footer | Select a card to inspect tool calls, source age, result, objections, cost and duration. Replay a past run, or follow a live one. | 
| Positions and Orders | Fills, remaining quantity, protected quantity, reserved exposure, pending/unknown broker actions | Expand position to pinned strategy and entry receipt. Separate actions for pause, cancel and flatten. Stale broker reads show timestamp. | 
| Strategy Library | Evidence, regime, status, capacity and version lineage | Compare backtest, forward paper and live on separate tabs; inspect losing trades, choose approved version or fork a research draft. | 
| Performance and Costs | Linked gross and net P&L, model spend, execution costs, open marks and unallocated research | Drill down by mandate, broker, run, agent, model or strategy. Toggle cash basis vs management attribution and display currency basis. | 
| Settings and Integrations | Agent Studio, credentials, broker capabilities, permissions, data rights, alerts, retention and export | Test read-only connection, review effective permissions, estimate worst-case spend and publish version with audit diff. | 
| Developer Console | API tokens and scoped clients, webhook deliveries, trace schema, adapter conformance, sandbox replay | Developer role only. Redacted fixture export, replay cursor, signed webhook retry; live state mutation still follows the same authority rules. | 

### Agent Room interaction contract
The header answers four questions immediately: which instrument and horizon, what the team is waiting for, how much it has spent, and whether there is any authorized live action. Each swimlane has queued, reading, evaluating, waiting, complete, blocked or expired. A lane shows one sentence of current work, not a stream of generated prose. Wall-clock duration includes wait time; tool and model latency are separate. Critical disagreement gets a visible entry with the superseding evidence or final rejection.
The inspector has Summary, Evidence, Tools, Costs and Developer Event tabs. A deterministic calculation opens its data inputs and formula version. A news claim opens the permitted source and observation time. A broker update links to an order receipt. Full trace export respects the viewer's role and original feed rights. For a long trace, group repeated monitor checks with counts and expand on demand. Maintain a keyboard-operated list equivalent of the timeline, plus text state labels, screen-reader live announcements for meaningful state changes and reduced-motion behavior.

Agent RoomPaper replay · instrument A

Confirmed issuer event
Two syndicated reports resolve to one original release. The event qualifies for the approved strategy window.Evidence E-14 · observed 15:09:41 UTC · synthetic feed
Illustrative trace. Select a role to inspect the evidence, challenge, order or outcome.
Responsive behavior. At narrow widths show the decision and spend first, then role list and an inspector sheet. A live draft opens a full-screen review with clear account, currency, quantity, limit, authority and expiry. Desktop supports side-by-side alternative strategies. Red and green never carry the meaning alone. Target WCAG 2.2 AA, visible focus, 200% zoom, locale-aware numeric formatting and explicit timezone on market events. Throttle visual updates, retain every canonical event and show a reconnecting/last-updated banner on stream interruption.

11

## Trace receipts and trade economics
Create a canonical, unsampled decision event stream. Every run, step, tool attempt, model call, risk decision, approval, broker acknowledgment, fill, correction and allocation has an event ID. Link events with a run ID, parent span IDs, decision ID, order group, position episode and trade ID as they become known. Audit belongs in durable storage. OpenTelemetry spans help diagnose timing across services and may be sampled separately. OpenTelemetry traces
A trade receipt is a versioned projection. It shows what was known when the trade was proposed, selected and rejected strategy versions, policy revision, approved terms, fill history, protective state, realized and marked P&L, direct and shared model costs, and adjustments. A receipt can be provisional while a broker fee or model invoice is pending. Reconciliation can revise the financial projection with an explicit adjustment event. The original evidence remains immutable under the retention policy.
```
{
  "schema_version": 1, "type": "strategy.selected", "seq": 18,
  "tenant_id": "demo-tenant", "run_id": "demo-run", "decision_id": "demo-decision",
  "environment": "paper", "parent_event_ids": ["quant-12", "challenge-17"],
  "occurred_at": "2026-11-20T15:10:00Z", "recorded_at": "2026-11-20T15:10:00.010Z",
  "strategy_version": "event-continuation@3", "evidence_refs": ["snapshot-42", "fit-07"],
  "summary": "Event continuation cleared the net edge and tail-loss gates.",
  "payload": {"score_bp": "18.0", "runner_up_bp": "6.0", "policy_revision": 12}
}

```

Usage ledger. For every attempt write provider request ID, route, model/revision, role, token categories, tool charges, request time, pricing SKU, price-table version, billed currency, conversion source, payer and invoice state. Distinguish uncached input, cached reads, cache creation, output, reasoning-as-subset or separately billed units according to provider contract. Store raw usage and normalized mutually exclusive billable buckets. Token price is per unit on an effective-dated schedule. Reconcile provider-reported cost or statement against the estimate. If usage is missing, show “pending” or an estimated range. Do not turn it into a zero.
Allocation. Charge direct analysis and monitoring to the decision episode. Split shareable analysis using an explicit pool ID, eligible beneficiaries, fixed cutoff, weights and rounding remainder. Weights sum to one. Unconsumed research and abstentions remain account or platform research overhead, visible in period returns. Billing a user and economically allocating platform spend are different books. Never expose other beneficiaries' identities. An actual broker statement can reconcile even when off-broker LLM charges are billed separately.
P&L. Store instrument quantity, multiplier, currency, fill price and FX source. Use a consistent cost-basis method (FIFO for the initial management ledger) with explicit lot allocations when several mandates hold the same ticker. Gross realized is close proceeds minus matched entry basis for a long. Net trade contribution subtracts explicit broker fees, financing, model and other attributable expense. Show implementation shortfall versus a recorded decision mid as a diagnostic. Actual fill P&L already contains spread and slippage. Show unrealized marked value separately with quote age and side/mid convention. Handle dividends, transfers, splits, fee corrections and FX variation through journals. Compute account-period net performance after all costs and external cash-flow adjustments; label taxes and tax reporting separately.
Budget example. A synthetic invocation uses 4,000 uncached input tokens at $2 per million, 1,000 cached tokens at $0.50 per million and 900 output tokens at $8 per million, of which 300 are reasoning tokens already included. Cost = $0.0080 + $0.0005 + $0.0072 = $0.0157. These are example rates. Price-version history and invoice reconciliation make old receipts explainable after rates change.

12

## PostgreSQL and storage design
Transactional source. Use PostgreSQL per account cell. Keep accounts, versions, approvals, reservations, intents, fills, usage entries, journals and an outbox in the same authoritative database when they must commit together. Local deployment uses one instance and bounded jobs with `FOR UPDATE SKIP LOCKED`. Hosted uses one write primary per shard, synchronous replication within the recovery boundary for money records, read replicas for reporting and connection pooling. Never rely on a read replica or a cache for admission to live risk.

| Logical relation | Key or constraint | Access pattern and ownership | 
| tenants, memberships, accounts, broker_connections | Tenant-bound identity; unique external account + broker + environment within ownership mapping | Authenticated routes verify membership, permissions and account ownership. Broker secrets stored by reference. | 
| mandates, mandate_versions, strategy_versions, model_profiles, prompt_versions | Immutable composite version keys and digests | New revisions are inserted. Mandates reference approved versions and effective intervals. | 
| snapshots, evidence_items, feature_windows | Dataset edition + as-of time + ID, content hash, license tag | Manifest in SQL, bulk data in object storage. Index instrument, horizon, knowledge time. | 
| opportunities, candidate_scores, decisions, approvals | One decision digest per immutable proposal; approvals bound to account, environment, expiry and actor | Query by mandate/time, instrument, run or rejection reason. | 
| workflow_runs, checkpoints, node_results, jobs | Thread and step identity, lease and epoch, next attempt, terminal state | Per-run ordering; unique accepted result per step and revision. | 
| account_state, risk_reservations, order_intents, broker_orders, executions | Unique intent/client order ID and scoped broker fill ID; database checks on positive quantities | Sequence changes by account. Pending unknowns retain reservation. Apply each economic fill once. | 
| journal_transactions, postings, lots, lot_matches, marks | Currency-balanced journals; one source key per event; positive lot matches | Derive current balances from journals. Reconcile to independent broker state and statements. | 
| trace_events, usage_attempts, charge_allocations | Unique run sequence and invocation attempt; allocations sum to invoiced cost | Cursor by run sequence, period-cost scan by tenant/date; archive encrypted permitted payload. | 
| inbox, outbox, delivery_attempts, reconciliation_breaks | Stable event ID, unique consumer receipt, delivery ordering key | At-least-once delivery; deduplicate in the same transaction as consumer state. | 
Physical layout. Put small authoritative tables on primary storage. Partition large append-only histories by time inside their owning shard. Where Postgres partition-local constraints cannot enforce global uniqueness, use an unpartitioned, account-scoped dedup table in the same transaction. Use B-tree indexes for account/time, run/sequence and broker IDs, partial indexes for open orders and unresolved breaks, BRIN for very large chronological scans. Bound JSONB to versioned payloads; money, environment, state, join keys and timestamps remain typed columns. Apply compression and columnar object archival to cold traces and market data.
Isolation. All private references carry tenant, account and mode or an unambiguous parent key. Use PostgreSQL row-level security with FORCE where required, a non-owner application role without BYPASSRLS, separate migration credentials, and transaction-scoped identity from verified middleware. Treat owner/privileged access separately. Pool checkout must never inherit a previous user's context. Test read, write, export and search across tenants, paper/live and role boundaries. PostgreSQL row security
Supporting stores. Object storage holds immutable Parquet partitions, replay manifests, snapshots, signed artifacts, backups and permitted evidence. Use checksums and version IDs. A stream bus such as Kafka carries market and domain events across hosted workers; per-account sequencing remains authoritative in the cell. ClickHouse can serve aggregate analytics and long-running trace searches. Redis may cache short-lived reads and quotas. Neither store authorizes broker actions. Start without either for local paper use. Optional pgvector indexes tenant-permitted knowledge; vector search is never a source of price, cash or authority.
Retention policy. Assign separate classes to financial books, user-visible decision receipts, restricted raw model payloads, licensed feeds and operational metrics. Archive and retain according to the jurisdiction, contractual use, user consent and legal holds. An initial engineering target of 30 days of hot traces is a storage choice, not a legal retention determination. Delete or anonymize eligible personal payloads and derived indexes; disclose when financial records must remain. Maintain a restore index from account and event date to archived objects.
See the implementation appendix for a PostgreSQL reference slice with composite keys, price constraints, RLS and atomic outbox boundaries.

13

## Public API and extension contracts
Publish OpenAPI 3.1 for REST, JSON Schema for decision evidence and an AsyncAPI description for streaming events. SDKs for Rust, Python and TypeScript share conformance fixtures. All private endpoints derive tenant identity from the authenticated principal. Environment and account are explicit in the URL or immutable parent resource. Validate ownership server-side even when a request contains an apparently valid object ID.

| Method and resource under /v1 | Request and permission | Result and concurrency semantics | 
| POST /accounts/{a}/mandates | Environment, funds, risk, strategy set, authority and budgets; mandate:write | 201 draft, revision and ETag. Activation uses a separately authorized transition. | 
| PATCH /mandates/{m} | If-Match plus changed fields and reason | 200 new draft revision, 412 on stale version; already-issued approvals remain bound to old terms and become ineligible when superseded. | 
| POST /mandates/{m}/runs | Trigger, as-of snapshot, optional fixture and idempotency key; research:run | 202 run ID. Same key and payload returns original result; changed payload returns 409. | 
| GET /runs/{r}/opportunities | Cursor and eligibility filter; research:read | Ranked candidates, strategies, score components, exclusions, version and as-of metadata. | 
| GET /runs/{r}/events | Last-Event-ID or cursor; trace:read | SSE event ID, schema and sequenced role event; expired cursor returns archive link or snapshot cursor. | 
| POST /decisions/{d}/approve | Proposal digest, account, environment, authority and expiry; trade:approve + step-up when required | Replays return prior disposition. Changed conditions return 409 REQUOTE_REQUIRED or 410 EXPIRED. | 
| POST /accounts/{a}/pause | Scope, reason and authority; risk:pause | Durable pause epoch and current in-flight count. Separate cancel/flatten endpoints require specific intent and authorization. | 
| GET /trades/{t}/receipt | Version or latest; performance:read | Versioned receipt, evidence lineage, usage, estimated/final status and reconciliation date. | 
| POST /model-profiles/{p}/test | Draft revision, fixture and test-spend limit; models:test | Schema/permission checks, projected maximum and metered probe result; test has no broker tools. | 
| POST /strategy-versions/{s}/evaluations | Dataset manifest, scenario suite and metric contract; strategy:evaluate | Accepted evaluation job, immutable report and promotion eligibility. | 
| GET /connections/{c}/capabilities | Instrument, session, mode; connection:read | Effective permissions, supported actions, test date, constraints, degraded flags and expiry. | 
Financial values travel as decimal strings with currency or instrument scale. Dates are RFC 3339 UTC plus the applicable exchange calendar. List endpoints use opaque stable cursors. Errors include code, safe human message, correlation ID, field-level violations, retry class and optional next action. Rate limits are per tenant, account, broker and provider; return retry hints for safe reads. Client cancellation stops waiting. It does not establish whether a broker action completed.
Webhooks. Use signed event envelopes, a key ID, timestamp, stable event ID and bounded replay window. Retries are at-least-once and can arrive out of order. Deliver from an outbox with exponential backoff, dead-letter inspection and user-authorized redelivery. Scope subscriptions by tenant and mode. Secret rotation supports overlapping verification keys. Machine clients have separate read, propose, approve and emergency scopes with expiry. Default external-agent tokens permit research and proposal only.
Strategy SDK. Provide `initialize(manifest)`, `on_snapshot(ctx)`, `on_fill(ctx)`, `on_timer(ctx)` and `explain(signal_id)`. Inputs are read-only snapshots, output a bounded list of typed signals or exit requests. A local CLI validates schemas, replays fixtures, checks deterministic outputs, measures CPU/memory and signs a package for the private registry. The broker SDK independently tests endpoint discovery, partial fills, unknown write, cancel/fill race, reconnect, throttling, corporate action, fee correction, expired auth and tenant isolation.

14

## Billion user capacity and reliability
Design for 1.2 billion registered users with an explicit workload. The following figures are sizing hypotheses and procurement inputs. They are not observed demand or benchmarks. Active funded accounts, correlated market events, market-data contracts, model quotas and broker capacity drive live feasibility.

| Peak planning input | Arithmetic | Design consequence | 
| 120M daily active, 12M simultaneous viewers | One uncached read per 10 s → 1.2M reads/s | Edge auth and materialized account projections. Bound per-account fan-out. | 
| Two coalesced updates/s per connected viewer, 300 bytes each | 24M deliveries/s → 7.2 GB/s, 57.6 Gbit/s payload before overhead | Regional relay fleets, multiplexed subscriptions, coalescing and slow-client resume. | 
| 1.2M daily trading accounts × 4 order submissions | 4.8M/day; 20% in 5 minutes → 3,200 submissions/s | Contract broker quotas against the burst. Budget 4× additional-event envelope as a separate 12,800 order events/s scenario. | 
| 40k shareable research bundles × 6 model calls + 100k private deep runs × 3 | 540k calls/day at assumed $0.02 each → $10,800/day | Cache only where rights permit. Private deep research is admitted by budget; most scans are numeric. | 
| 20M decision episodes/day × 18 records × 1 KB | 360 GB/day raw, 10.8 TB per 30 days before indexes or replicas | Cold archive, compression, per-tenant trace quotas and retention classes. Market feeds and model payloads sized separately. | 
| 200 account cells in the example | Average 60k concurrent viewers, 6k reads/s and 16 order submits/s per cell at modeled peak | Skew dominates averages. Provision the busiest cell and failover capacity; test a 10× hot-symbol event independently. | 
A cell groups tenant accounts, a Rust execution fleet, its Postgres shards, read models, broker-specific dispatch queues and budget counters. Route on a stable account-to-cell directory keyed by legal region. Public research distributes by instrument and entitlement. A hot symbol fans out through topic relays. Research deep dives are coalesced by snapshot and mandate compatibility; account-specific sizing and authority always run privately. Adding cells or shards is a deployment operation, independently of app registration growth.
Market capacity is a product constraint. If many accounts select the same signal, the aggregate proposed size may swamp expected liquidity even when each user is small. Reserve per-instrument/venue/strategy capacity with a short-lived signed allocation lease, sized against a conservative participation and impact curve. Do not multiply the same market-wide capacity by cell count. A coordinator can preallocate disjoint capacity slices to cells whose sum is bounded; reduce slices when liquidity falls. Use published fair-queue and expiry rules, account for conflicts and avoid disclosing other orders. Under scarcity shrink or reject according to the authorized envelope. Parallel broker orders remain distinct customer orders. Batching or cross-account allocation would require separate market, broker and regulatory design.
Admission under burst. Prioritize reconciliation, existing protection and risk-reducing actions over new alpha, then interactive reads over historical exports. Maintain separate queues and quota pools. On feed loss stop affected entries; on LLM outage keep deterministic monitors active; on broker outage display exposure and last confirmed protective order. Expire stale work at dequeue, limit backlog and tell users when demand exceeded the decision window. A tenfold increase in private research volume increases variable model calls by 2.7M/day in this scenario. Require quota, budget and degraded-mode tests before expanding access.

### Service objectives and disaster recovery

| Proposed objective | Measurement boundary | Response | 
| p99 ≤10 ms risk computation | In-process checks on a fresh snapshot, excluding durable commit and network | Benchmark with real portfolio sizes and correlated exposure checks. | 
| p99 ≤100 ms local admission | Approved intent received in home cell to committed reservation/outbox, under design load | Report serialization retries, queue lag and commit latency separately. | 
| p95 ≤2 s live trace freshness | Canonical event committed to authorized UI delivery under normal connectivity | Resume by sequence; skip cosmetic animation first. | 
| 99.95% monthly trading admission availability | Eligible, fresh, authorized requests processed within SLO; disclose broker and feed availability separately | Burn-rate alerts by broker and cell. A policy rejection is a valid outcome. | 
| Region recovery target 30 min | Loss of a whole serving region to safely resumed admission | Fence old writer, recover durable state, reconcile with broker, then resume. | 
| No acknowledged financial-intent loss within the synchronous replication boundary | Commit and failover tests across designated fault domains | Where regional DR is asynchronous, declare its separate RPO target ≤60 s and quarantine until full broker reconciliation. | 
Measure broker ACK and fill times separately for each venue, order type and session; the application cannot promise when an order will fill. Keep explicit durability modes. For zero regional RPO, require synchronous cross-region financial commit or deny that tier when the quorum cannot commit. Do not count unknown submissions as failed solely because the local record is missing after DR. Use recovery scans, broker activity and protected backups.
Game day. Kill the primary after writing an outbox but before acknowledgment, disconnect the broker stream during partial fill, partition the old owner from its lease authority, inject delayed duplicate fills and replay the last five minutes. Verify old writers cannot submit via gateway epoch checks; unresolved in-flight external writes remain unknown and block overlap. Shadows and workers can replay. Only one gateway has active write credentials/egress authority per account epoch. A backup restore must run with egress disabled until reconciliation passes.

15

## Local package and hosted deployment
Ship versioned releases for Linux amd64 and arm64 as OCI images plus a Compose bundle, configuration schema, migrations, seeded synthetic market fixture, signed strategy samples, CLI, health checks and offline replay. On macOS/Windows the Docker VM runs the Linux images. Local baseline target for fixture trading with externally hosted LLMs is 4 CPU cores, 8 GB RAM and 20 GB free disk. This is a benchmark target; disk growth follows feed and trace retention. Local inference is separately sized against the installed model, memory, quantization and available accelerator.

| Service in the package | Local profile | Hosted equivalent | 
| Web/API and Rust account worker | Default; UI embedded in API image, execution worker separate process and identity | Stateless regional edge plus account-cell execution fleet | 
| Research worker | Default; deterministic fixture provider, optional API key or Ollama | Autoscaled job workers, private model egress gateway and rate pools | 
| PostgreSQL and migrations | Default; named volume and one-shot migrator, database kept private | Managed database or operator, per-cell replication, PITR and tested failover | 
| Evidence and fixtures | Local mounted object directory with content hashes | Encrypted object storage, versioning, lifecycle and residency policies | 
| Broker gateway | Paper simulator in default network; dedicated live deployment with secret mount | Isolated, monitored gateway per venue/region and scoped account tokens | 
| Optional components | Profiles for Ollama, telemetry and extended analytics | Dedicated inference fleet, event bus, durable analytics and observability | 
Target release interface. The commands below specify what the future distributed package must support. Image digests, a signed checksum manifest and the Compose files ship with that release. The specification itself is not an executable trading release.
```
# From an extracted and signature-verified release bundle
./deskctl init --mode paper --bind 127.0.0.1
docker compose config --quiet
docker compose up -d --wait
./deskctl doctor
./deskctl replay fixtures/earnings-session --seed 42
./deskctl receipt --latest --format json

```

`init` generates local secrets and config, installs a synthetic fixture and prints a one-use setup URL. It refuses to overwrite an existing installation. The first fixture replay runs without broker or model keys; seeded provider outputs are labeled as fixtures. To use Ollama, enable the `ollama` profile, install a supported model, check available memory and run Agent Studio's probe. On supported desktop systems a user can also configure a host-resident inference endpoint for accelerator access. Docker Compose profiles
Compose contract. Pin every release image by digest and use non-root processes, read-only filesystems where feasible, named data volumes, resource ceilings and restart policies. The migrator takes an advisory lock, checks compatible schema versions, applies bounded migrations and exits. API/worker readiness requires successful migration. Liveness tests process health; readiness also checks its own critical dependencies. Bind only the UI/API to 127.0.0.1 by default. Secret mounts carry separate DB roles and provider/broker credentials. The hosted ingress terminates TLS, enforces identity and restricts admin routes. Live egress requires an explicit credential and signed activation, separate from changing a Compose profile.
Backups and upgrades. The CLI exports a consistent manifest, database backup/restore point, associated object versions, schema version and separately recoverable encrypted keys. Restore to a new volume, verify checksums, replay balances and reconcile before enabling egress. Never delete volumes in an ordinary upgrade. Use expand/backfill/contract migrations, shadow reads, signed rollback-compatible release bands and blue/green API deployment. A destructive schema downgrade requires restore to a compatible snapshot plus reconciliation of intervening activity.
Deployment tiers. A single host gives one failure domain and useful local/paper operation. A hosted pilot moves Postgres, backups, secrets, TLS and alerting into managed services and requires live on-call coverage. The global tier adds regional Kubernetes cells, autoscaled research and relay workers, progressive rollout, region-aware secrets, stream bus, read replicas and reserved broker capacity. Same code, manifests and conformance fixtures run across tiers. Managed dependencies and capacity differ by tier. Local Docker alone does not deliver the global availability targets.

16

## Security governance and operating controls
Use passkeys or OIDC with MFA for hosted accounts, short-lived sessions, role and account-bound scopes, explicit expiry and step-up auth for enabling live, increasing risk limits or changing broker credentials. Separate development, paper and live environments through identifiers, networks, secret stores and databases at hosted scale. Broker tokens never enter browser storage, prompts or telemetry. Prefer delegated authorization for hosted integrations and revoke at disconnect. BYOK model credentials carry a spend scope and audit trail.

| Trust boundary | Control and test | 
| News, filings, MCP results and retrieved text | Treat content as untrusted data; validate tool arguments against capability, tenant, purpose and network allowlist. Test deceptive instructions embedded in a news fixture. | 
| Strategy and extension code | Signed artifacts, pinned dependencies, restricted execution environment, CPU/memory limits, no ambient filesystem or network access. Validate reproducible fixtures before publication. | 
| Provider egress | Redact private data, restrict route/region, verify retention terms and enforce budget before dispatch. No unapproved downstream model fallback. | 
| Financial and identity records | Encrypt in transit and at rest, envelope-encrypt secrets, rotate keys, test tenant isolation and access revocation. Keep auditable break-glass access and allowlisted support tools. | 
| Audit and incident response | Signed daily digest over ordered records, externally retained immutable checkpoints, redacted exports, restoration drills and documented escalation owner. Tamper evidence does not recover missing source data. | 
| Abuse and market conduct | Restrict self-crossing and duplicate intents, monitor synchronized activity and order/cancel bursts, detect suspicious coordination, enforce per-venue throttles and escalate with audit evidence. | 
Hosted commercial launch is jurisdiction-specific. Determine who provides advice, who has discretion to trade, who routes orders, who receives compensation, whether accounts are linked or opened, who has custody, and how performance is advertised. Obtain jurisdiction-specific review and broker/market-data permissions before enabling each combination. Build a signed entitlement matrix keyed by region, account, asset class and mode. Broker onboarding, KYC/AML, sanctions, reporting and supervision responsibilities must be allocated with partners where applicable. Relevant US reference points include SEC guidance on automated advice and FINRA guidance for member firms using algorithmic strategies. SEC automated advice guidance · FINRA Notice 15-09
Operating dashboards. Page the execution owner on an unknown order, flatten failure, uncovered filled quantity outside tolerance, stale broker stream with open exposure, cash mismatch or conflicting writer epoch. Page data operations on gaps, excessive feed lag and symbol mapping changes. Research operations owns runaway model spend, malformed outputs, calibration drift and provider outages. Client-facing notification identifies affected account/mode, remaining risk, last confirmed facts, available actions and next update. Deduplicate alerts by incident while retaining all source events.
Operational closure. On an incident, freeze affected entry paths, preserve live protections where verified, reconcile external activity, communicate exposure and disposition, remediate, replay the incident fixture and require an authorized restart. Store severity, owner, timestamps and affected accounts. Publish trust indicators from actual observed health and test results.

17

## Delivery plan and release gates
Deliver vertical slices that end in an inspectable trade receipt. A roadmap stage is complete only after a reviewer can reproduce its acceptance evidence. Strategy performance and broker approval are independent from software readiness.

| Gate | Shippable slice | Evidence required to advance | 
| A · Reproducible local paper | Install, synthetic feed, single deterministic strategy, account ledger, receipt and clean restore | Fresh install on both CPU architectures; two replays of one seed produce identical economic events, excluding infrastructure IDs/timing. No broker credentials required. | 
| B · Agent research desk | Point-in-time ingest, two-stage rank, strategy registry, bounded graph, Agent Room and all six provider adapters | Schema, retry, costs, unsupported-setting and fallback fixtures pass; citations resolve; abstentions visible; model-free baseline comparison published. | 
| C · Broker paper | Alpaca paper, manual orders and corrections, monitor, native order support, costs and replay | Reconcile cash and quantity across partial/cancel/unknown sequences. Retain distinct paper namespace and reconcile restart. | 
| D · Limited live | One contracted combination of broker, region and asset class with explicit approval | Broker certification, legal/data agreements, operator coverage, chaos tests, model/strategy evaluation, tested kill path, signed capital cap. | 
| E · Mandated execution and new adapters | Bounded mandate authority, external client support, Robinhood live where approved | Expiry/revocation and MCP schema change tests, account scope, reconciliation and capacity commitments. Independently certify each adapter. | 
| F · Global cells | Sharded accounts, regional capacity allocation, identity directory, fair fan-out, disaster recovery | Load by scenario and cell skew, regional restore, double-writer prevention, quota agreements and measured unit economics at each expansion step. | 

### Tests that decide whether live trading may open
- Two concurrent mandates see the last $1,000 and each proposes an $800 order. Exactly one reservation succeeds. Updating a dashboard cannot override the rejected reservation.
- Broker accepts a submission but the response times out; the worker and database leader then restart. The order stays unknown until correlated. No duplicate external exposure is created.
- A 40-share entry fills 16, then 24 after a cancellation request. Show actual filled quantity, confirmed protected quantity, reservation release and the cancel disposition without double counting.
- A headline is corrected after the decision. Historical replay sees the original version at decision time; the live monitor sees the correction and opens an invalidation event.
- A provider reports total output and reasoning as a subset. Recompute the example charge of $0.0157. An interrupted billable attempt remains pending; a no-trade run appears in overhead.
- A user tightens a limit during approval, switches paper/live tabs and reconnects an old SSE stream. The prior digest is rejected and no cross-mode data or authority leaks.
- Broker-native stop is unavailable or rejected after a partial fill. The UI displays uncovered shares, the incident pages the owner, and only the preauthorized protective response may proceed.
- A hot symbol reaches its globally allocated capacity in two regions. Total reservations stay below the global ceiling even if each region would independently accept the next order.
- Revoke an agent profile mid-run and lose the LLM service while a position is open. Block new model-dependent decisions; the deterministic risk monitor and confirmed broker-native orders continue.
- Restore a host from backup with open live positions. Execution egress stays disabled until the writer is fenced, journals balance, pending submissions and external fills are reconciled, and an operator confirms the account disposition.
Launch decisions still requiring external evidence. Obtain broker distribution terms, market/news rights including model and derived-data use, region-specific regulatory analysis, bank and broker throughput commitments, measured model invoices and stress-tested infrastructure costs. Validate a strategy prospectively at the intended size. Registered population is a design input. Live coverage, positive expectancy and global throughput are earned through these tests.

18

## Implementation appendix

### Order admission and accounting invariants
Account identity. The system must map one physical broker account to one authoritative writer within its scope. Multiple workspaces that legitimately share account access delegate to the same account authority. Mapping validation must detect duplicate onboarding. The application never infers account uniqueness from a masked account number.
Atomic admission. The following schema excerpt implements the cash reservation, immutable entry intent, tenant policy and outbox insert for one initial asset class. The service must also validate signed authority, active strategy and risk revisions, order precision, current quotes, exposure, account ownership and aggregate reservations. Only its trusted database role can call this operation. The RLS tenant setting must be established by trusted middleware inside a transaction. End users never receive SQL access, and application roles must lack ownership and BYPASSRLS.

PostgreSQL reference schema and reservation function
```
-- PostgreSQL 16+ reference slice for long-only, USD, whole-share entries.
-- Run in an empty database. The caller owns migration, not application credentials.
CREATE SCHEMA desk;
CREATE TYPE desk.environment AS ENUM ('paper', 'live');

CREATE TABLE desk.account (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    writer_epoch bigint NOT NULL CHECK (writer_epoch > 0),
    available_usd numeric(24,8) NOT NULL CHECK (available_usd >= 0 AND available_usd < 'Infinity'::numeric),
    reserved_usd numeric(24,8) NOT NULL DEFAULT 0 CHECK (reserved_usd >= 0 AND reserved_usd < 'Infinity'::numeric),
    entry_enabled boolean NOT NULL DEFAULT false,
    PRIMARY KEY (tenant_id, account_id, environment)
);

CREATE TABLE desk.entry_intent (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    intent_id uuid NOT NULL,
    client_order_id text NOT NULL,
    decision_digest text NOT NULL,
    strategy_digest text NOT NULL,
    instrument_id text NOT NULL,
    quantity bigint NOT NULL CHECK (quantity > 0),
    limit_usd numeric(24,8) NOT NULL CHECK (limit_usd > 0 AND limit_usd < 'Infinity'::numeric),
    fee_cap_usd numeric(24,8) NOT NULL CHECK (fee_cap_usd >= 0 AND fee_cap_usd < 'Infinity'::numeric),
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, account_id, environment, intent_id),
    UNIQUE (tenant_id, account_id, environment, client_order_id),
    FOREIGN KEY (tenant_id, account_id, environment)
        REFERENCES desk.account
);

CREATE TABLE desk.outbox (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    intent_id uuid NOT NULL,
    event_type text NOT NULL,
    seq bigint GENERATED ALWAYS AS IDENTITY,
    published_at timestamptz,
    PRIMARY KEY (tenant_id, account_id, environment, intent_id, event_type),
    FOREIGN KEY (tenant_id, account_id, environment, intent_id)
        REFERENCES desk.entry_intent
);
CREATE INDEX outbox_pending ON desk.outbox (seq) WHERE published_at IS NULL;

CREATE TABLE desk.fill (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    intent_id uuid NOT NULL,
    broker_execution_id text NOT NULL,
    quantity bigint NOT NULL CHECK (quantity > 0),
    price_usd numeric(24,8) NOT NULL CHECK (price_usd > 0 AND price_usd < 'Infinity'::numeric),
    venue_time timestamptz NOT NULL,
    received_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (tenant_id, account_id, environment, broker_execution_id),
    FOREIGN KEY (tenant_id, account_id, environment, intent_id)
        REFERENCES desk.entry_intent
);

CREATE FUNCTION desk.current_tenant() RETURNS uuid
LANGUAGE sql STABLE AS $$
    SELECT NULLIF(current_setting('desk.tenant_id', true), '')::uuid
$$;

DO $$
DECLARE rel text;
BEGIN
    FOREACH rel IN ARRAY ARRAY['account','entry_intent','outbox','fill'] LOOP
        EXECUTE format('ALTER TABLE desk.%I ENABLE ROW LEVEL SECURITY', rel);
        EXECUTE format('ALTER TABLE desk.%I FORCE ROW LEVEL SECURITY', rel);
        EXECUTE format('CREATE POLICY tenant_scope ON desk.%I
            USING (tenant_id = desk.current_tenant())
            WITH CHECK (tenant_id = desk.current_tenant())', rel);
    END LOOP;
END $$;

-- Invoked once by the trusted risk service AFTER its policy and authority checks.
-- A duplicate intent rolls back its attempted cash update in the same transaction.
-- The API then returns the existing intent only after verifying request digest.
CREATE FUNCTION desk.reserve_entry(
    p_tenant uuid, p_account uuid, p_mode desk.environment, p_epoch bigint,
    p_intent uuid, p_client text, p_decision text, p_strategy text, p_symbol text,
    p_quantity bigint, p_limit numeric, p_fee numeric, p_expiry timestamptz
) RETURNS void LANGUAGE plpgsql SECURITY INVOKER AS $$
DECLARE cash_needed numeric := p_quantity * p_limit + p_fee;
BEGIN
    IF p_quantity IS NULL OR p_quantity <= 0 OR p_limit IS NULL OR p_limit <= 0
       OR p_limit >= 'Infinity'::numeric OR p_fee >= 'Infinity'::numeric
       OR p_fee IS NULL OR p_fee < 0 OR p_limit <> round(p_limit, 8)
       OR p_fee <> round(p_fee, 8) OR p_expiry IS NULL
       OR p_expiry <= clock_timestamp() THEN
        RAISE EXCEPTION 'invalid or expired terms';
    END IF;
    UPDATE desk.account
       SET available_usd = available_usd - cash_needed,
           reserved_usd = reserved_usd + cash_needed
     WHERE (tenant_id, account_id, environment) = (p_tenant, p_account, p_mode)
       AND writer_epoch = p_epoch AND entry_enabled AND available_usd >= cash_needed;
    IF NOT FOUND THEN RAISE EXCEPTION 'account admission failed'; END IF;
    INSERT INTO desk.entry_intent
        (tenant_id, account_id, environment, intent_id, client_order_id,
         decision_digest, strategy_digest, instrument_id, quantity, limit_usd,
         fee_cap_usd, expires_at)
    VALUES (p_tenant,p_account,p_mode,p_intent,p_client,p_decision,p_strategy,
            p_symbol,p_quantity,p_limit,p_fee,p_expiry);
    INSERT INTO desk.outbox
        (tenant_id,account_id,environment,intent_id,event_type)
    VALUES (p_tenant,p_account,p_mode,p_intent,'entry.ready');
END $$;
REVOKE ALL ON ALL FUNCTIONS IN SCHEMA desk FROM PUBLIC;

```

Ledger posting contract. At entry fill, debit securities at cost and credit broker cash for price × quantity. Recognize fees with a separate expense/cash journal. At exit, debit cash for proceeds, credit securities for matched lot basis, and post the difference to realized gain/loss. Track trade-date versus settled cash in distinct subaccounts where settlement affects buying power. External model charges debit research expense and credit provider payable or external billing, preserving reconciliation of broker cash. For multi-currency trades use explicit FX clearing accounts per currency. Enforce balanced postings per transaction and currency with a deferred constraint/controlled posting function. Unique source keys prevent duplicate economic entries. Append reversal and replacement journals for busts and fee adjustments.
Application checks after every event. Filled quantity equals the sum of active executions after corrections. Filled plus leaves cannot exceed the effective order quantity except a quarantined broker discrepancy. The sum of mandate reservations cannot exceed the account-authorized amount. Lot quantities sum to the reconciled position after corporate actions. Protective coverage cannot exceed the confirmed exposure without a certified reduce-only mechanism. An execution with no recognized local intent enters a separately identified external-activity workflow. The illustrative fill table covers desk-originated entries only.

### Deployment manifest
The base Compose topology runs a self-contained fixture desk. In the production release, deskctl produces the environment file, role-specific secrets and bootstrap account, verifies image signatures, and owns generated configuration permissions. The three image variables require actual locked release references. The example database directory assumes a pinned PostgreSQL 16 image. The default worker has simulator-only egress. Optional overlays introduce approved model egress, a broker paper gateway, local inference or a separately authorized live gateway.

Docker Compose paper deployment manifest
```
name: research-desk
# Reference topology. Release engineering supplies real digest-pinned images,
# deskctl-generated secret files, signed fixtures and the application binaries.
x-desk: &desk
  image: ${DESK_IMAGE:?set signed Rust release image by digest}
  read_only: true
  tmpfs: [/tmp]
  security_opt: [no-new-privileges:true]
  cap_drop: [ALL]
  restart: unless-stopped
services:
  postgres:
    image: ${PG_IMAGE:?set tested PostgreSQL image by digest}
    environment:
      POSTGRES_DB: desk
      POSTGRES_PASSWORD_FILE: /run/secrets/db_admin
    secrets: [db_admin]
    volumes: [pgdata:/var/lib/postgresql/data]
    networks: [book]
    healthcheck:
      test: [CMD-SHELL, "pg_isready -U postgres -d desk"]
      interval: 5s
      timeout: 3s
      retries: 20
  migrate:
    <<: *desk
    command: [migrate, --bootstrap-roles]
    restart: "no"
    environment: {DESK_DB_HOST: postgres, DESK_DB_NAME: desk}
    secrets: [db_admin, db_api, db_worker, db_research]
    networks: [book]
    depends_on: {postgres: {condition: service_healthy}}
  api:
    <<: *desk
    command: [serve, --listen, "0.0.0.0:8080"]
    environment: {DESK_DB_HOST: postgres, DESK_DB_NAME: desk, DESK_MODE: paper}
    ports: ["127.0.0.1:8080:8080"]
    networks: [book, front]
    secrets: [db_api]
    depends_on: {migrate: {condition: service_completed_successfully}}
    healthcheck:
      test: [CMD, deskctl, health, --local]
      interval: 10s
      timeout: 3s
      retries: 12
  account-worker:
    <<: *desk
    command: [worker, --gateway, simulator]
    environment: {DESK_DB_HOST: postgres, DESK_DB_NAME: desk, DESK_MODE: paper}
    volumes: [evidence:/var/lib/desk/evidence]
    networks: [book]
    secrets: [db_worker]
    depends_on: {migrate: {condition: service_completed_successfully}}
  research:
    <<: *desk
    image: ${RESEARCH_IMAGE:?set signed research image by digest}
    command: [research-worker, --provider, fixture]
    environment: {DESK_DB_HOST: postgres, DESK_DB_NAME: desk, DESK_MODE: paper}
    volumes: [evidence:/var/lib/desk/evidence]
    networks: [book]
    secrets: [db_research]
    depends_on: {migrate: {condition: service_completed_successfully}}
networks:
  book: {internal: true}
  front: {}
volumes:
  pgdata: {}
  evidence: {}
secrets:
  db_admin: {file: ./secrets/db_admin}
  db_api: {file: ./secrets/db_api}
  db_worker: {file: ./secrets/db_worker}
  db_research: {file: ./secrets/db_research}

```

### Benchmark and unit economics worksheet
Measure Rust hot paths with recorded workloads, warmed caches and cold-start trials. Sweep 1, 10, 100 and 1,000 positions/account; small and wide universes; order/cancel storms; cold and hot instruments; and node/region recovery. Capture CPU, allocations, RSS, lock wait, WAL bytes, network time and p50/p95/p99/p99.9 latency. Track local computation, database commit, broker acknowledgment and execution time separately. Replay the same data in the simulator and live-shadow path, then compare normalized decisions to detect semantic drift.
For an LLM role, log incremental net value from an identical-opportunity ablation, incremental model cost, added decision delay, schema failure, unsupported claims and abstention quality. Diagnose whether slower research erodes the strategy's edge. For subsecond alpha, use offline agent research, precomputed approved signals and a deterministic online execution policy. Route a price-sensitive decision to abstention if its remaining horizon cannot accommodate research plus approval plus broker latency.
Monthly platform cost model = compute + database replicas and I/O + retained bytes + outbound deliveries + licensed feeds/news + broker minimums + model calls + operations and compliance. For each volume tier compute cost per active account, per resolved opportunity and per completed order. In the scale scenario, each extra 1 KB per decision record adds 360 GB/day before replication; a $0.01 increase in average model call cost adds $5,400/day. Vary these independently of registration count. A positive trade contribution can coexist with negative platform economics.

### Handoff checklist
The first end-to-end engineering milestone is a single command that starts the paper desk, replays a fixture, emits a candidate table, selects or rejects a strategy, records an order or abstention, and lets a user inspect the trace and costs. Deliver the normalized schema, reference simulator, risk property tests, broker conformance kit and receipt contract with that slice. A designer can prototype Agent Room against the same event fixtures. A quant developer can substitute a challenger strategy and reproduce the exact decision diff. A release owner can independently verify permission boundaries, replayability and reconciliation before opening a funded account.

19

## End-to-end implementation guide
Build the desk around one verifiable transaction. This chapter assigns code ownership, defines the interfaces between the agent loop and the trading engine, and specifies what must pass before moving from a local replay to a funded account.
19.1 Build order and first working trade19.2 Repository and dependency map19.3 Market data to a reproducible candidate19.4 Build the agent harness19.5 Introduce services and migrations in dependency order19.6 Broker and monitoring implementation19.7 Model routing and the developer workflow19.8 API and UI wiring19.9 Continuous delivery and production cutover19.10 Downloadable acceptance case and engineering handoff

### 19.1 Build order and first working trade
Start with a single cash-funded paper account, a synthetic issuer event and a 40-share position. Build the path that can explain exactly where the cash went. Once that path can survive restarts, connect the first external paper broker. Add model providers and agent roles against the same fixture. This sequence gives the designer, quant researcher and execution engineer one shared definition of a completed trade.

| Increment | Implement in this order | Dependency | Exit test | 
| 1. Contracts and fixtures | Instrument and money types, event envelope, JSON schemas, simulated clock, instance seed, test tenant and migrations | Empty repository | Rust, Python and TypeScript decode the same fixture. Wrong scale, currency, tenant and environment are rejected. | 
| 2. Deterministic paper trade | As-of snapshot, strategy signal, account admission, outbox, simulator, fills, FIFO lots, journal and receipt | 1 | A replay closes the test position and matches the expected cash, cost and P&L in §19.10. The second run in the same account produces no duplicate effects. | 
| 3. Agent and operator desk | Durable research graph, evidence tools, one news analyst, token meter, mandate editor, approval and timeline | 2 | A corrected headline, expired approval and budget exhaustion each produce an inspectable decision. Restart a waiting run and resume it once. | 
| 4. External paper connector | Alpaca paper credentials, stream, cursor-based backfill, reconciliation, rate control | 2–3 | An induced disconnect during a partial fill converges to broker quantities and cash. Paper and simulator receipts identify their execution sources. | 
| 5. Team and provider expansion | Challenger, alternate provider adapters, capability-driven controls, independent score comparison | 3–4 | Baseline, single-agent and team variants use identical eligible triggers. Each reports its own decision delay, trades, skips and costs. | 
| 6. Live pilot and scale | Live credential boundary, jurisdiction and venue eligibility, scoped approval, incident controls, regional ownership | 4–5 and external certification | Run a capital-capped pilot only after restore, reconciliation and kill-switch exercises pass. Scale after measured load and broker capacity justify the next tier. | 

### 19.2 Repository and dependency map
Use one repository initially so a schema change can land with its producers, consumers and migration. Each binary owns a process identity. A Rust crate is a compile-time boundary and can share a binary with other crates. Keep the public client independent of internal transport so a later service split does not change a customer's integration.
```
apps/desk-web/                 React and TypeScript routes, forms, trace inspector
apps/deskctl/                  init, doctor, migrate, replay, reconcile, receipt
services/desk-api/             Rust HTTP API, identity, command validation, SSE
services/account-worker/       Rust admission, dispatch, event ingestion, reconcile
services/research-worker/      Python scheduler, LangGraph nodes, model gateway
crates/domain/                 IDs, money, quantities, event and error types
crates/market/                 feed adapters, calendar, symbol master, snapshots
crates/features/               timestamped rolling features, warm-up checks
crates/strategy/               signed manifests, numeric screen and scoring
crates/risk/                   sizing and account policy evaluation
crates/execution/              pure order reducer and external command planner
crates/brokers/                simulator, Alpaca and Robinhood MCP adapters
crates/ledger/                 journals, lots, corrections and reconciliation
crates/storage/                PostgreSQL repositories, inbox, outbox and leases
contracts/                     OpenAPI, events, proposal schemas, test vectors
strategies/event-continuation/ manifest, bounded parameters, frozen test model
db/migrations/                 ordered SQL with version and checksum
fixtures/earnings-session/     clock, source events, fills, charges, expected outputs
deploy/                        Compose base, signed release locks, hosted overlays
tests/                         contract, replay, chaos, integration and UI suites

```

Dependency rule. Domain types reference no adapter or database driver. Risk and order reducers accept typed values and return a decision or transitions. Inject a clock, market snapshot and account revision. SQL repositories commit the results. A broker adapter receives only a committed command, account-scoped credential and deadline. A research worker can call snapshot, feature, scenario and proposal endpoints. Its identity cannot dispatch intents or mutate cash.
Reference technologies. Use Tokio and Axum for Rust services, SQLx with checked queries for PostgreSQL, Serde for wire types, a Python worker with Pydantic boundary validation, and a React client generated from OpenAPI types. Lock Cargo, Python and frontend dependencies. Runtime integration tests own wire compatibility. Share numeric logic by calling the versioned Rust scorer from research through an internal API; the agent never reimplements scoring in its prompt. Local and hosted deployments use the same reducer and schema versions.

### 19.3 Market data to a reproducible candidate
- Ingest. The adapter assigns a stable source event key, records the source clock, first-seen time and revision, then stores the permitted payload. Commit the normalized event and the feed cursor together or resume from an earlier cursor and deduplicate. Quarantine a sequence gap with the affected instruments and interval.
- Resolve. Map the issuer and venue to the time-valid instrument ID. Distinguish the original release from syndicated copies using a source document ID and content fingerprint. Keep ambiguous mappings in a review queue with an expiry.
- Freeze. Build a manifest of permitted source revisions known by the decision cutoff. Include the security master, market calendar revision, feature versions and snapshot ID. Compute a digest of its canonical bytes. A later correction creates a new manifest and triggers reevaluation of open exposure.
- Screen. Compute liquidity, spread, warmup and universe eligibility in Rust. Emit one row per candidate with component values, units, horizon, cutoff, classifier/model digest and any exclusion code. Cache on snapshot, market-data rights, horizon and strategy version.
- Rank. Enumerate eligible strategy versions per candidate. Run the registered scenario estimator and ranking formula in Chapter 5 at feasible size. Persist each score and alternative. Re-evaluate if the executable price, quantity, available capacity or validity window changes.
- Submit research work. Create a run referencing the immutable candidate set. When the shortlist is empty, emit a completed no-trade receipt with reasons. This consumes no LLM call.
First strategy contract. For the event-continuation fixture, the input is a confirmed issuer release, pre-release consensus vintage, subsequent eligible quote, permitted window and point-in-time volatility. The analyst labels whether the release contains new information and returns the source IDs. A versioned statistical artifact supplies the conditional payoff distribution. The strategy returns direction, horizon, entry collar, exit rule, invalidation conditions and expiry. In the synthetic fixture the statistical artifact is precomputed. A production fit must pass independent walk-forward, cost and forward-paper validation before registry promotion.
Information-time test. Inject release v1 at 15:09:41 UTC and its correction v2 at 15:12:00 UTC. A run frozen at 15:10:00 must read v1 even when replayed after 15:12. A later run must read v2. Query the system by historical knowledge time as well as publication time. Check this at the database, feature cache, retrieval index and UI evidence link.

### 19.4 Build the agent harness
Treat the graph as a state machine. Persist the large immutable evidence objects separately and pass their references between nodes. Suggested graph state includes the authenticated scope, run ID, graph revision, snapshot, mandate revision, candidate set, required roles, branch results, conflicts, budget reservation IDs, decision digest and terminal reason. Every update carries an expected revision. A fan-out merges results by role and logical invocation, in a stable order so a change in worker completion order cannot change the numeric score.

| Node | Reads and writes | Transition | 
| freeze | Verifies provenance, age and entitlement, writes pinned snapshot and model/prompt versions | Invalid input → abstain. Eligible candidates → plan. | 
| plan | Selects required roles and atomically reserves their worst-case cost | Insufficient budget → cheaper previously approved plan or abstain. | 
| collect | Runs eligible analysts in parallel, validates evidence IDs against pinned data, writes findings | Join when all required roles finish. Required deadline breach → abstain. | 
| challenge | Evaluates the highest-impact contradiction and records the claim/evidence pair | One targeted evidence refresh allowed. Unresolved hard objection → abstain. | 
| select | Calls numeric scoring and sizing services, emits proposal plus alternatives and cost basis | No eligible score → abstain. Valid proposal → authority check. | 
| authority | Suspends on approval, or identifies applicable expiring delegated mandate | Approved/current → submit proposal to account service. Changed terms → new digest and review. | 
| watch | Subscribes to order, fill, expiry and invalidation events | Open position → monitor. Closed/reconciled → outcome review. | 
| review | Joins frozen forecast, realized trade, costs and evaluation labels | Writes a receipt revision and optional strategy research ticket. | 
Per-role interface. Every model call takes a task, schema version, allowed evidence handles and a deadline. A news finding returns `claim, novelty, evidence_ids, observed_at, contradiction_ids, missing_inputs`. Numeric values that influence execution must be obtained from validated tools. An evidence ID must exist in the frozen manifest and be readable by this run. A failed validation records the attempted response digest; the one permitted repair attempt shares the original deadline and budget.
Worker lifecycle. Lease the job and increment its fencing epoch. Look up its logical invocation before calling a provider. Reserve the maximum billable cost. Persist an attempt ID and send the request. On success, record usage and result references, settle the reservation and enqueue the next node in a transaction. If the response is lost, charge state becomes pending reconciliation; any permitted retry gets a distinct attempt ID. Accept at most one logical result while accounting for every potentially billed call.
Approval boundary. Use the graph thread ID for research resumption. The account service issues the approval record bound to user, account, mode, proposal digest and expiry. Commit the approval decision and a wake-up event before resuming the graph. Keep a pre-interrupt node safe to replay and isolate irreversible effects in the account service. LangGraph documents that an interrupted node starts again from its beginning when execution resumes. LangGraph interrupts · Checkpoint persistence
Context assembly and learning. Assemble trusted instructions first, then the active role policy and typed tool schemas, frozen market context, retrieved evidence and approved prior episodes. Allocate an input-token envelope per section. When trimming, preserve the signed mandate and evidence provenance. Persist the context digest, source IDs, omissions and prompt revision. The outcome reviewer writes a hypothesis to the registry review queue. Only a separately evaluated publication changes executable parameters.

### 19.5 Introduce services and migrations in dependency order

| Migration family | First writer | Required keys and invariants | 
| 001 Identity and authority | API / admin plane | Tenant, mode, account, membership, broker connection, current writer epoch; unique physical account-to-owner mapping. | 
| 002 Research configuration | Registry / settings API | Immutable prompt, strategy, model and mandate revisions; effective intervals; secret references. | 
| 003 Market and research | Ingest / research worker | Unique source revision and snapshot digest; run with pinned manifest and role/profile versions; attempt distinct from invocation. | 
| 004 Decisions and commands | Account service | Proposal, approvals, idempotency record, risk reservation, order intent and outbox; bind to tenant, mode and account. | 
| 005 Books and reconciliation | Broker consumer / ledger | Unique scoped broker execution, immutable journal source key, matched lots, fee correction, cursors and unresolved breaks. | 
| 006 Experience and billing | Read-model / usage worker | Per-run event sequence, projection watermark, receipt revisions and immutable usage allocations; trace and cost queries indexed. | 
The SQL in Chapter 18 implements part of family 004 and its account and fill dependencies. Extend it through ordered migrations. Give each service a minimal database role. Keep shared domain events in one append-only envelope and project account views separately. Partition high-volume append tables only after the tested volume requires it. Record migration checksums; rehearse an upgrade on a recent scrubbed snapshot before changing a live cell.
Transaction T1 — accept proposal. Authenticate principal and verify the existing idempotency record by scope, key and canonical request hash. The same key and different payload returns a conflict. Lock the current account and all affected mandate reservations in stable order. Verify authority, current epoch, policy, quote validity, available cash, existing exposure, proposed size and capacity lease. Atomically write the accepted idempotency result, reserve cash/risk, append intent and outbox. On serialization failure retry the entire transaction with a bounded backoff and re-read all checks. External broker I/O starts after commit. PostgreSQL isolation and retries
Transaction T2 — dispatch. A worker claims the outbox row with a short lease, persists its dispatch attempt and stable client order ID, commits, then invokes the adapter. Process SIGTERM by stopping new claims and persisting unresolved attempt status. An expired dispatch lease means the outcome is uncertain until correlated. A lookup can close the ambiguity. A missing result from an eventually consistent broker lookup alone cannot authorize a duplicate send.
Transaction T3 — book execution. Insert the broker execution inbox key, lock the order and lot rows, apply the fill once, move actual cash and cost basis, recompute protection for cumulative filled quantity and emit an event. If the dedup key exists with the same payload, return the previous disposition. A different payload with that key opens a correction workflow. Out-of-order acknowledgments cannot decrease filled quantity. Release the unfilled reservation only after terminal disposition, and retain sufficient reserve for unresolved fees.
Transaction T4 — settle receipt. Reconcile trade-date and settled balances to the appropriate broker snapshot/statement, match charges to attempts, allocate shared costs, then publish the next receipt revision. Balancing transfer and journal entries use immutable source IDs. A late fee posts a compensating journal and new cost revision. The receipt continues to point to the original evidence and decision hash.

### 19.6 Broker and monitoring implementation
Define the adapter as a Rust trait with typed operations for capability discovery, read account, positions, open orders, submit, lookup, cancel, replace, execution backfill and streaming updates. A command response is one of confirmed acceptance, confirmed rejection or unknown outcome. Capture the native identifiers and raw response digest. Offer a polling-only implementation only if its history and lookup behavior pass the strategy's execution requirements.

| Connector milestone | Implementation work | Failure fixture | 
| Deterministic simulator | Inject clock, sequence and seeded fill schedule. Reuse the production order reducer and journals. Mark every fill source as simulation. | Two partial entries, two exits, duplicate execution event and a fee arriving after close. | 
| Alpaca paper | Separate paper endpoint, credential, connection identity and mode. Save order IDs, consume trade updates, and backfill missed fills and balances after reconnection. | Lose the submit response and the next update. Resolve by lookup/history or hold the order unknown. Paper results carry the broker simulator assumptions. Alpaca paper environment | 
| Robinhood MCP | Dedicated gateway handles user authorization, certified server and tool schemas, account scope, eligibility, quantity/precision and normalized response mapping. External clients receive a proposal interface. | A changed tool schema, revoked scope or ambiguous order lookup suspends affected writes. External orders enter the manual-activity reconciliation path. External agent onboarding | 
| Additional venue | Implement capability manifest and normalized operations. Pass contract fixtures per instrument, session and environment. | Unsupported stop or replacement yields an explicit capability rejection. Capability drift invalidates affected strategies. | 
Position supervision. At the first fill, create a position episode with the strategy version, exit conditions, held quantity and desired protective quantity. On each subsequent fill, compute the difference between desired coverage and confirmed broker coverage. Route one risk-reducing adjustment through the same intent journal and update the displayed coverage only on confirmation. On restart, enumerate every open episode, working order and outstanding adjustment before resuming entries. An LLM timeout has no effect on previously authorized deterministic exit rules.
Error routing. A timeout on a market-data read may be retried before expiry. A broker write timeout goes to reconciliation. A revoked credential opens an operator incident with the last confirmed exposure and protection. A risk veto is a completed business decision. No path silently switches venue, account, strategy, or environment. Keep the loss limit, pause flag, order status and protection status independently visible.

### 19.7 Model routing and the developer workflow
Adapter interface. Implement `discover_models()`, `capabilities(model_revision)`, `validate(profile)`, `estimate_upper_bound(request, tariff)`, `invoke(request, attempt_id)`, `cancel_attempt()` and `normalize_usage(response)`. Return a structured result or typed failure with provider request ID, actual upstream, observed latency, billed buckets and finality. Persist the original usage summary before normalization. Treat provider cancellation as a best effort until usage is confirmed.
Implement the settings editor against capabilities. The API returns each field's type, allowed values, units, supported range, incompatibilities, source revision and refresh time for the selected model. The UI renders effort levels or token budgets only when supported. Server validation repeats every check at publish and at call time. A provider adapter unit test uses a compatible profile, an incompatible profile, a timeout and a response with cached and reasoning-token details. Apply the same tests to OpenAI, Anthropic, Google, Groq, OpenRouter and Ollama using each adapter's documented semantics from Chapter 9.
Publish sequence. Save a draft → validate against the exact model and provider route → estimate maximum charge → run a metered test on the standard evidence packet → compare structured output, eligibility and spend → publish an immutable profile. The receipt records requested alias, resolved model, route, prompt revision and recorded usage. If an upstream model version cannot be pinned, record that reproducibility limit and rerun the evaluation suite when its behavior changes.
Spend control. Before fan-out, lock the run and daily budget rows in a consistent order. Admit a call only when settled spend plus outstanding reservations plus its maximum new charge fits each budget. Hold funds per attempt, settle from observed billable units and release excess. A parent reservation transferred to child calls must be consumed once. A failure with unknown billing keeps its reservation pending. Meter local model inference time separately from provider invoices. Run a nightly reconciliation keyed on provider, billing period, upstream request ID where available and tariff version; unresolved aggregate differences remain visible.

### 19.8 API and UI wiring
Use one complete interaction to bring up the API and client together. Create and activate a paper mandate, start a research run, watch its events, approve an eligible proposal, and retrieve the resulting receipt. Derive tenant and permissions from authentication. Reloading or opening two tabs must not repeat an approval or generate a duplicate trade.

| Client action | Server contract | Client behavior | 
| Activate a mandate | Proposed route `POST /v1/mandates/{id}/activate` with If-Match, mode, account, policy digest and idempotency key | Show effective limits and revision. On a stale edit reload the latest version and present a field diff. | 
| Start a run | `POST /v1/mandates/{id}/runs` accepts trigger, pinned snapshot or allowed fixture and a request key; returns 202 with run ID | Route to Agent Room. Recover the same run after refresh. | 
| Load a timeline | Proposed `GET /v1/runs/{id}/snapshot` returns role states and last sequence from one consistent projection; subscribe to `/events` after that sequence | Apply only increasing sequences. Detect a gap, fetch missing canonical events or reload the snapshot, then reconnect. | 
| Compare opportunity | `GET /v1/runs/{id}/opportunities` returns ranked candidate/strategy rows with score units, skip reason, decision ID and expiry | Click a score to inspect the lower bound, tail loss, horizon, size and source snapshot. | 
| Approve exact terms | `POST /v1/decisions/{id}/approve` binds authenticated actor to the digest, account, mode and expiry; current terms are rechecked by the account service | Disable repeat submits while pending. After a network error fetch authoritative status. A changed digest requires the user to inspect the new proposal. | 
| Inspect result | `GET /v1/trades/{id}/receipt` returns a revision, journal/usage watermarks and separate broker-cash and strategy contribution fields | Label costs pending or final. Link any revised receipt to the adjusting event and earlier revision. | 
Client components. Build an account-and-mode context provider, typed API client, mandate form, rank table, trace event reducer, evidence drawer, order status view and receipt component. Partition query/cache keys by tenant, account and environment. On account switch close the stream, discard the local approval draft and fetch the new snapshot before enabling actions. Use a read-only story/fixture for each loading, empty, stale, disconnected, abstained, approved, partially filled, uncovered, unknown and reconciled state. The compact/mobile layout must keep quantity at risk and pending authority visible without opening a drawer.
Trace projection. Assign canonical monotonic sequence numbers transactionally per run; domain events can arrive with earlier venue timestamps. Present both event time and receipt order on request. The research worker publishes typed task summaries, role, call count and spend. The broker consumer publishes actual fills and coverage. The UI renders them from server facts. A model's textual prediction cannot advance a trade to “filled.” Protect trace reads and exports with the same account and source rights as the originating event.

### 19.9 Continuous delivery and production cutover

| Pipeline stage | Required checks | Failure disposition | 
| Pull request | Rust format, lint and tests, Python type/schema tests, TypeScript compile, previous-reader/new-writer compatibility, numeric test vectors | Block merge on a schema break, failed invariant or different replay economics without an intentional version change. | 
| Database integration | Start from empty and previous released schemas, apply migrations, verify RLS with real service roles, exercise concurrent submissions and transaction retries | Reject a release that leaks a tenant, over-reserves money or cannot upgrade production-shaped data. | 
| Artifact build | Reproducible OCI images, pinned dependencies, software bill of materials, signatures and a release manifest matching binary, schema and model contracts | Refuse installation on digest mismatch. Test local init, restart, backup and restore on both target architectures. | 
| Ephemeral deployment | Bring up Compose, run offline fixture, exercise UI approval and receipt export, restart workers at defined failure points | Verify same economic facts, no credential requirement for the fixture, and no unauthorized egress. | 
| Paper and shadow | End-to-end broker reconciliation, adverse spreads, old data, model outage, overlapping mandates and terms changed after approval | Quarantine the affected broker/strategy capability. Preserve protective supervision and evidence. | 
| Live pilot | Signed limits, broker approval, support coverage, on-call ownership, predeclared evaluation window and rollback rehearsal | Disable new exposure on unexpected orders, position breaks, missing coverage or policy breach. Resolve the actual broker state before reactivation. | 
| Hosted expansion | Measure peak broker submissions, fan-out lag, Postgres lock/WAL behavior, model quotas and hot-symbol participation per cell | Split along account ownership and entitlement cohorts. Test safe migration/fencing at each new capacity tier. | 
Bootstrap runbook. A release bundle supplies the signed OCI digest lock, CLI, Compose manifest, first-party migrations and fixtures. On a clean host run the Chapter 15 installation sequence. A health report should list the database schema, fixture availability, mode, gateway capabilities, time skew, feed health, stream lag and model route status. An offline fixture provider is healthy without an API key. A live gateway with expired authorization remains unavailable for new actions.
Deployment order. Apply backward-compatible schema expansion, deploy readers that can interpret both event versions, then enable new writers. Backfill using stable cursors, counts and checksums per shard. Remove old fields only after all readers, receipts, replay jobs and the documented rollback horizon are compatible. Test rollback by stopping new entries, keeping risk supervision available, reverting compatible services, and reconciling outstanding intents. External fills persist across an application rollback.
Home-cell migration. Freeze new entries for the migrating broker account, drain or mark in-flight writes unknown, capture the final event high-water mark, transfer journals and reservations, then reconcile directly against broker state. Change the directory epoch and revoke the old gateway's write authority before allowing the new cell to submit. Verify protection on every open position and publish a migration receipt. Abort migration on a position mismatch or active ambiguous submission while maintaining a named owner for outstanding risk.

### 19.10 Downloadable acceptance case and engineering handoff
The downloadable fixture and Python checker define the financial contract for the first implementation. They run without dependencies or broker keys. Download both files to the same directory. The checker independently computes the expected receipt from raw fixture events. Once the desk is implemented, pass its exported receipt projection as a second argument to compare actual results field by field.
```
python3 check_receipt.py fixture.json
python3 check_receipt.py fixture.json actual-receipt.json

```

Synthetic trade fixture and expected receipt

```
{
  "case_id": "earnings-session-v1",
  "environment": "paper",
  "currency": "USD",
  "opening_broker_cash": "2050.00",
  "strategy_version": "event-continuation@3",
  "decision_at": "2026-11-20T15:10:00Z",
  "source_versions": [
    {
      "id": "release-v1",
      "known_at": "2026-11-20T15:09:41Z"
    },
    {
      "id": "release-v2",
      "known_at": "2026-11-20T15:12:00Z"
    }
  ],
  "limit_price": "50.05",
  "planned_quantity": 40,
  "entry_fee_buffer": "1.00",
  "events": [
    {
      "execution_id": "E1",
      "side": "buy",
      "quantity": 16,
      "price": "50.00",
      "fee": "0.10"
    },
    {
      "execution_id": "E2",
      "side": "buy",
      "quantity": 24,
      "price": "50.05",
      "fee": "0.10"
    },
    {
      "execution_id": "E2",
      "side": "buy",
      "quantity": 24,
      "price": "50.05",
      "fee": "0.10"
    },
    {
      "execution_id": "X1",
      "side": "sell",
      "quantity": 25,
      "price": "50.80",
      "fee": "0.10"
    },
    {
      "execution_id": "X2",
      "side": "sell",
      "quantity": 15,
      "price": "50.60",
      "fee": "0.10"
    }
  ],
  "llm_direct": "0.72",
  "llm_allocated": "0.12",
  "other_allocated": "0.16",
  "expected_receipt": {
    "environment": "paper",
    "currency": "USD",
    "strategy_version": "event-continuation@3",
    "evidence_at_decision": [
      "release-v1"
    ],
    "unique_executions": 4,
    "open_quantity": 0,
    "entry_reservation": "2003.00",
    "entry_basis": "2001.20",
    "exit_proceeds": "2029.00",
    "gross_realized": "27.80",
    "broker_fees": "0.40",
    "broker_cash_after_fills": "2077.40",
    "llm_total": "0.84",
    "net_contribution": "26.40"
  }
}

```

Python receipt checker

```
"""Usage: python3 check_receipt.py fixture.json [exported-receipt-projection.json]"""
import argparse
import json
from datetime import datetime
from decimal import Decimal as D
from pathlib import Path

def read(path):
    return json.loads(Path(path).read_text(encoding="utf-8"))

def project(f):
    unique = {}
    basis = proceeds = fees = D(0)
    held = 0
    for event in f["events"]:
        key = event["execution_id"]
        if key in unique:
            if unique[key] != event:
                raise ValueError("Conflicting execution payload for " + key)
            continue
        unique[key] = event
        qty = event["quantity"]
        px = D(event["price"])
        fee = D(event["fee"])
        if qty <= 0 or px <= 0 or fee < 0:
            raise ValueError("Invalid execution economics")
        if event["side"] == "buy":
            basis += qty * px
            held += qty
        elif event["side"] == "sell" and qty <= held:
            proceeds += qty * px
            held -= qty
        else:
            raise ValueError("Unexpected side or excess sale")
        fees += fee
    if held:
        raise ValueError("This acceptance case requires a fully closed position")
    gross = proceeds - basis
    llm = D(f["llm_direct"]) + D(f["llm_allocated"])
    stamp = lambda value: datetime.fromisoformat(value.replace("Z", "+00:00"))
    values = {
        "entry_reservation": f["planned_quantity"] * D(f["limit_price"]) + D(f["entry_fee_buffer"]),
        "entry_basis": basis, "exit_proceeds": proceeds,
        "gross_realized": gross, "broker_fees": fees,
        "broker_cash_after_fills": D(f["opening_broker_cash"]) + gross - fees,
        "llm_total": llm,
        "net_contribution": gross - fees - llm - D(f["other_allocated"])
    }
    return {
        "environment": f["environment"], "currency": f["currency"],
        "strategy_version": f["strategy_version"],
        "evidence_at_decision": [v["id"] for v in f["source_versions"]
            if stamp(v["known_at"]) <= stamp(f["decision_at"])],
        "unique_executions": len(unique), "open_quantity": held,
        **{key: format(value, ".2f") for key, value in values.items()}
    }

def compare(expected, actual):
    differences = {key: {"expected": value, "actual": actual.get(key)}
                   for key, value in expected.items() if actual.get(key) != value}
    if differences:
        raise SystemExit(json.dumps(differences, indent=2))

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("fixture")
    parser.add_argument("receipt", nargs="?")
    args = parser.parse_args()
    fixture = read(args.fixture)
    expected = project(fixture)
    compare(expected, fixture["expected_receipt"])
    if args.receipt:
        compare(expected, read(args.receipt))
    print(json.dumps(expected, indent=2))

```

Expected evidence. The fixture starts with $2,050.00, reserves $2,003.00, and receives five execution messages describing four distinct fills. After both exits, the account has zero shares and $2,077.40 in trade-date broker cash. Gross realized gain is $27.80. Deducting $0.40 in broker fees, $0.84 in direct and allocated LLM charges, and $0.16 in other costs leaves $26.40 net contribution. Off-broker costs explain the difference between the cash increase and strategy contribution. Only release v1 was known at decision time. The checker covers one fully closed long position in USD and a desk-local cost projection. It tests the accounting expectation independently of the future broker integration.
Failure drills for the same case. Deliver E2 twice with the same payload, then again in a separate scenario with a different price. The first replay is harmless; the conflicting payload must open a break. Withhold confirmation after submit and restart the dispatcher. The original reservation remains until correlated. Move the corrected release's knowledge time across the cutoff, then demonstrate that the change is visible only in eligible snapshots. Pause during approval and show the rejection with zero new exposure. Disconnect the UI stream between the two exits and verify that a reconnect displays all four unique fills.
Economic evaluation gate. On identical eligible triggers, compare the deterministic baseline, a news-assisted variant and the full team. Predeclare the universe, horizon, capital, risk limits, experiment family, benchmark and statistical gate. Charge all attempts and no-trade overhead. Use the price available after each variant's own delay. Simulate opportunity cost and liquidity limits consistently. Inspect per-trigger differences and uncertainty across independent time blocks. A team role graduates only after it contributes enough net benefit within the allowed drawdown and latency. Synthetic acceptance and broker-paper fills establish engineering behavior. A live pilot must independently establish actual execution quality.
Handoff by owner. Backend delivers a replayable trade receipt and invariants. Quant research delivers the frozen estimator, strategy manifest and evaluation report. The agent engineer delivers typed node outputs, bounded retries, provider metering and replayable evidence. Frontend delivers trace, approval and receipt screens driven by the same events. Platform engineering delivers installation, migration, restore, monitoring and incident drills. The release owner signs a single evidence bundle linking all six outputs to the same repository commit, schema revision, strategy digest and fixture version.
Return to the beginning