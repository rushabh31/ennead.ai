# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

Everyday investors who want to hand research and trading to a team of AI agents and mostly watch, approve and understand (confirmed by the owner, 2026-11-30). They are not assumed to read charts fluently. They use the product on desktop and on a phone equally, so both layouts get full design attention.

Secondary roles from the specification: workspace owners who configure integrations, researchers who publish strategy versions, operators who can pause or freeze.

## Product Purpose

A trading desk where a team of AI agents researches, finds candidates, picks a strategy, enters a trade, manages it and exits, inside limits the user sets. The unit of work is a mandate: one account, a capital allocation, a set of instruments, a risk policy, a model budget and an authority level. Success means the user can see what the agents are doing and why, can stop them at any moment, and can reconstruct every decision afterwards. A profitable outcome cannot be guaranteed, and the product says so.

## Positioning

Agents author a versioned Trade Plan (thesis, entry, stop, targets, conditions that end the thesis). Deterministic Rust code checks every plan against the user's mandate and executes it. The user watches the plan, each revision and the reason for it live on the price chart. Agents propose; the user's limits decide.

## Operating Context

- Modes: historical replay, paper trading, and live trading on Alpaca. Live is off by default and gated: the operator flag `DESK_LIVE_TRADING=enabled` on the API and the worker, the five live-access steps finished with a typed GO LIVE, live authority that has not expired or been revoked, and an Alpaca live connection. With the flag off, a live worker only manages exits for positions already open. The crew starts live runs by itself only when the user chose Automatic execution and a person approved both the strategy version and its calibration; otherwise it only proposes. Alpaca live has never been exercised against the real service.
- Journey: set up a mandate, configure the agent team, watch the opportunities the crew finds in its daily discovery scan, open the live trade view, approve or decline, follow fills and protection, review the receipt.
- The user is sometimes asked a question by the agents and must be able to answer from a phone.
- Money, prices and quantities are always exact decimals supplied by the server. The interface never computes fills or profit.

## Capabilities and Constraints

- Fifteen existing screens stay, with their routes, content and behaviour: Desk, Opportunities, Agent Room, Orders, Receipts, Mandates, Audit, Settings, Live, Studio, Providers, Brokers, Strategies, Evaluation lab, Performance.
- Stack: React 19, TypeScript, Vite, hash routing, server data over REST and a live event stream.
- Nine agent roles in a fixed order: coordinator, news analyst, technical analyst, quant researcher, strategy selector, challenger, portfolio planner, position monitor, outcome reviewer.
- Agent commentary shown to users is the agents' written summaries. Raw model reasoning is never stored or displayed.
- The paper/live distinction, the pause control, loss limits, order status and protection status must each stay independently visible.
- Product name: Ennead AI (it replaced "Vector Trading Desk").

## Brand Commitments

The owner asked for the quality level of an enterprise production product such as Stripe or Robinhood, and for the previous prototype look to be replaced entirely. The name is Ennead AI. The look (wordmark, palette, type) is fixed by the Ennead_10 reference (`docs/design/ennead-v10-reference.html`); see DESIGN.md.

## Evidence on Hand

- Synthetic fixture sessions in `fixtures/` (earnings session, wide-spread session) with bars, evidence, agent outputs and an expected receipt. All demonstration data is synthetic and must be labelled so.
- The prototype in `docs/requirements/ui-reference/` is the record of content and behaviour, not of the look.
- There are no real customers, testimonials, performance records or benchmarks. None may be invented.

## Product Principles

1. Show the plan, not just the result: where the agents entered, where they intend to exit, and what would change their mind.
2. The user's limits always win, and the controls that stop the agents are never more than one action away.
3. Plain language first. A number appears with what it means for the user's money.
4. Never overstate: paper is labelled paper, estimates are labelled estimates, pending is labelled pending.
5. Everything shown can be traced to a recorded event.

## Accessibility & Inclusion

WCAG AA contrast, full keyboard access, and gain or loss never signalled by colour alone.
