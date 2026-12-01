/**
 * The deviations table: every deliberate difference between the app and docs/design/ennead-v8-reference.html (Ennead_8).
 *
 * Nothing else is excused. The structural run applies the entries that fit the cell (route, book) to the REFERENCE's
 * skeleton before comparing (and to the reference page itself, so the box and screenshot checks see the same change).
 * An entry that does not match exactly `count` (default 1) place(s) in the reference fails the cell, so a stale entry
 * cannot linger. With PARITY_SUBJECT=ref the entries are ignored on both sides.
 *
 * Kinds
 *   text       one text node of the reference, exact text (whitespace collapsed)      -> `app` text
 *   attr       one attribute of the elements `selector` matches                       -> `app` value (null = no attribute)
 *   remove     the element(s) `selector` matches (optionally only those whose text is `hasText`) -> gone
 *   behaviour  something the skeleton cannot show (a dialog, a palette action, a status line): the flow specs open it
 *              on the reference and on the app and assert `ref` and `app` respectively
 *
 * Selector syntax (the subset the matcher implements): compounds of `tag.class[attr][attr="value"]` joined by a space
 * (descendant) or `>` (child). tests/ui-parity/DEVIATIONS.md is generated from this file:
 *   node tests/ui-parity/gen-deviations.mjs          (rewrite)    node tests/ui-parity/gen-deviations.mjs --check
 *
 * This file imports nothing so that node can load it directly.
 */

export type Book = 'paper' | 'live' | 'both';

interface Base {
  id: string;
  /** route names, or 'all' for the shell (every route) */
  routes: readonly string[] | 'all';
  book: Book;
  /** how many places the reference has per cell (default 1) */
  count?: number;
  reason: string;
}
export interface TextDeviation extends Base {
  kind: 'text';
  ref: string;
  app: string;
}
export interface AttrDeviation extends Base {
  kind: 'attr';
  selector: string;
  attr: string;
  /** exact value in the reference; null = the reference has no such attribute */
  ref: string | null;
  app: string | null;
}
export interface RemoveDeviation extends Base {
  kind: 'remove';
  selector: string;
  hasText?: string;
}
export interface BehaviourDeviation extends Base {
  kind: 'behaviour';
  /** where it shows (read by the flow spec and printed in the table) */
  where: string;
  ref: string;
  /** null = the reference's text/action must be absent in the app */
  app: string | null;
  /**
   * A state no browser flow can reach (no reference state, a server failure, a Market run): the repo-relative path of
   * the test that asserts the row instead. That file must mention the id, so the row still cannot linger.
   */
  covered?: string;
}
export type Deviation = TextDeviation | AttrDeviation | RemoveDeviation | BehaviourDeviation;

export const DEVIATIONS: readonly Deviation[] = [
  {
    id: 'shell-live-strip',
    kind: 'text',
    routes: 'all',
    book: 'live',
    ref: 'You are in the live book. This prototype simulates the broker, so no real order can be sent.',
    app: 'You are in the live book. Orders you approve here go to your live broker account once live access is unlocked.',
    reason: 'Live routing to Alpaca is real behind the operator flag and the five live-access steps; the sentence would be untrue.',
  },
  {
    id: 'settings-reset-workspace',
    kind: 'remove',
    routes: ['settings'],
    book: 'both',
    selector: 'button.btn.danger',
    hasText: 'Reset workspace',
    reason: 'No server-side reset exists; the desk keeps its data in PostgreSQL.',
  },
  {
    id: 'settings-subtitle',
    kind: 'text',
    routes: ['settings'],
    book: 'both',
    ref: 'Preferences for this browser workspace.',
    app: 'Preferences for this workspace.',
    reason: 'Preferences are stored by the desk, not in the browser.',
  },
  {
    id: 'settings-data-store',
    kind: 'text',
    routes: ['settings'],
    book: 'both',
    ref: 'This browser',
    app: 'Local PostgreSQL',
    reason: 'The data store is the desk database.',
  },
  {
    id: 'settings-schema',
    kind: 'text',
    routes: ['settings'],
    book: 'both',
    ref: 'Fixture v2',
    app: 'Fixture v1',
    reason: 'The row shows the schema version the server reports (the mock server reports 1).',
  },
  {
    id: 'providers-notice',
    kind: 'text',
    routes: ['providers'],
    book: 'both',
    ref: 'Prototype connections are local configuration records. Use a vault reference or a temporary demo key. Connection checks validate the fixture configuration offline.',
    app: 'Connections are stored by the local desk. Use a vault reference or a temporary session key held in server memory. Connection checks validate the fixture configuration offline.',
    reason: 'Connections are stored by the desk and session keys live in server memory, not in the browser.',
  },
  {
    id: 'providers-session-key-help',
    kind: 'behaviour',
    routes: ['providers'],
    book: 'both',
    where: 'Add provider dialog, Temporary demo API key field help',
    ref: 'Held in memory until reload. Enter a test value only.',
    app: 'Held in server memory until restart. Enter a test value only.',
    reason: 'The session key is held by the server, not the page.',
  },
  {
    id: 'brokers-form-notice',
    kind: 'behaviour',
    routes: ['brokers'],
    book: 'both',
    where: 'Configure integration dialog notice',
    ref: 'Save a local setup draft. Broker authentication and external execution require the backend gateway.',
    app: 'Save a setup draft. Broker credentials are read by the account worker only. Live routing stays locked until live access is unlocked.',
    reason: 'The backend gateway exists; the sentence states how credentials and live routing really work.',
  },
  {
    id: 'brokers-simulator-dialog',
    kind: 'behaviour',
    routes: ['brokers'],
    book: 'both',
    where: 'Inspect simulator dialog',
    ref: 'Executes the seeded KITE scenario in your browser. Partial fills, duplicate-fill suppression and trade economics come from a fixed replay.',
    app: 'Executes the seeded KITE scenario on the desk paper simulator. Partial fills, duplicate-fill suppression and trade economics come from a fixed replay.',
    reason: 'The simulator runs in the desk, not in the browser.',
  },
  {
    id: 'studio-draft-status',
    kind: 'behaviour',
    routes: ['studio'],
    book: 'both',
    where: 'status line after Save draft',
    ref: 'Draft saved locally.',
    app: 'Draft saved.',
    reason: 'Drafts are saved on the server, not locally.',
  },
  {
    id: 'performance-subtitle-live',
    kind: 'text',
    routes: ['performance'],
    book: 'live',
    ref: 'Closed fixture trades · attributed economics in USD · simulated results',
    app: 'Closed fixture trades · attributed economics in USD',
    reason: 'Live results are not simulated.',
  },
  {
    id: 'audit-subtitle-live',
    kind: 'text',
    routes: ['audit'],
    book: 'live',
    ref: 'Workspace configuration changes and simulated trading events.',
    app: 'Workspace configuration changes and paper and live trading events.',
    reason: 'The activity log lists both books, and live trading events are real, not simulated.',
  },
  // ---- FIX-WEB round 1: Market runs, live access, safety and economics -------------------------------------------
  // Additions have no reference wording: `ref` is the reference text at the same place (asserted on the reference, so
  // the row goes stale if that place changes) and `app` the added text. Rows for states the reference cannot reach
  // (a Market run, an expired authority, server data the fixture never omits) say so in `where`; their flow asserts
  // the reference's own state and the app's new one.
  {
    id: 'room-new-run-price-source',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'Start a research run dialog: an added "Price source" field (Recorded session / Market) after Mandate; Market replaces "Market snapshot" with "Symbol" from the book\'s own connection universe',
    ref: 'Market snapshot',
    app: 'Price source',
    reason: 'R5-2: Market (wall-clock) runs are the only runs that can route live; the reference only knows recorded sessions.',
  },
  {
    id: 'room-new-run-live-notice',
    kind: 'behaviour',
    routes: ['room'],
    book: 'live',
    where: 'Start a research run dialog notice, live book, recorded session',
    ref: 'Runs use frozen market evidence and simulated model responses.',
    app: 'Recorded sessions use frozen market evidence and never send a live order; only Market runs can.',
    reason: 'R5-9: in the live book the reference sentence claims simulation; a recorded session never routes live.',
  },
  {
    id: 'room-new-run-market-notices',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'Start a research run dialog, Market source (no reference state): wall-clock notice; with no symbols, "No symbols in the market universe yet" and Open Broker connections; live book without an Alpaca connection, Open Live access; Start disabled',
    ref: 'Market snapshot',
    app: 'Market runs read real quotes for the symbol on the wall clock.',
    reason: 'R5-2: a Market run needs a symbol of the book\'s own connection universe (empty until set).',
  },
  {
    id: 'brokers-market-universe-form',
    kind: 'behaviour',
    routes: ['brokers'],
    book: 'both',
    where: 'Alpaca integration dialog: an added form "Market symbols" (Symbols, Data feed, Save symbols) after the integration form',
    ref: 'Save integration draft',
    app: 'Market symbols',
    reason: 'R5-2: the connection\'s market universe and data feed decide what a Market run may trade.',
  },
  {
    id: 'strategies-live-approval-form',
    kind: 'behaviour',
    routes: ['strategies'],
    book: 'both',
    where: 'Strategy card dialog: an added form "Live approval" (eligibility, who approved, typed APPROVE <id>, withdraw) after the card',
    ref: 'Compare in evaluation lab',
    app: 'Live approval',
    reason: 'R3-6: only an approved strategy version may trade in the live book; the approval is recorded by a person.',
  },
  {
    id: 'room-market-no-controls',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'Agent Room, Market run (no reference state): the scrub slider, play and speed controls are absent',
    ref: 'Replay position',
    app: null,
    reason: 'R5-11: a wall-clock run has no fixed session to scrub, pause or speed up.',
  },
  {
    id: 'room-market-countdown',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'Agent Room call card, Market run (no reference state): the expiry chip counts down; once expired: the notice and Get fresh terms',
    ref: 'expires 10:15',
    app: 'expires in',
    reason: 'R5-11: a Market decision expires 60 s of wall time after it waits; an expired one can be requoted into a new run.',
  },
  {
    id: 'room-market-data-line',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'Agent Room, Market run (no reference state): a notice above the room grid with market.data_label, the IEX indicative note and a refusing-quote warning; before the first bar "Waiting for the first one-minute bar"',
    ref: 'Who is doing what',
    app: 'Real market data',
    reason: 'R5-2: real quotes have a source and a freshness the user must see before approving.',
  },
  {
    id: 'shell-locked-banner-reason',
    kind: 'behaviour',
    routes: 'all',
    book: 'live',
    where: 'locked banner after live access was set up (revoked, expired, operator flag off)',
    ref: 'Every screen works the same here, but nothing can be started or approved until you finish live access setup.',
    app: 'Live trading was revoked. Unlock again to trade live.',
    reason: 'R5-5: the server names what holds the book shut; the reference words every case the same.',
  },
  {
    id: 'shell-live-strip-expiry',
    kind: 'behaviour',
    routes: 'all',
    book: 'live',
    where: 'live strip, armed live book: the authority expiry is appended',
    ref: 'You are in the live book.',
    app: 'Live authority expires',
    reason: 'R5-5: an expiring authority must be visible before it locks the book.',
  },
  {
    id: 'room-live-review-no-day-order',
    kind: 'behaviour',
    routes: ['room'],
    book: 'live',
    where: 'Review live order dialog subtitle (and, for a Market decision, "expires in M:SS")',
    ref: 'day order',
    app: null,
    reason: 'R1-13: the proposal names no time in force; the dialog shows one only when the proposal carries it.',
  },
  {
    id: 'room-call-card-stress-missing',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'call card gap-loss tile when the mandate\'s stress limit is not loaded (no reference state)',
    ref: 'your limit',
    app: 'stress limit not loaded',
    reason: 'R5-10: a missing limit is not $0.00.',
  },
  {
    id: 'guard-revoke-after-expiry',
    kind: 'behaviour',
    routes: ['guard'],
    book: 'both',
    where: 'Revoke and lock after the live authority expired (no reference state): enabled while the server says revocable',
    ref: 'Revoke and lock',
    app: 'All agent authority in the live book. Live locks again.',
    reason: 'R1-13: an expired authority can still be revoked.',
  },
  {
    id: 'receipt-market-label',
    kind: 'behaviour',
    routes: ['room', 'receipts'],
    book: 'both',
    where: 'receipt dialog of a Market run (no reference state): the pill is the server label; no allocation pools, the allocation note instead of other allocated costs',
    ref: 'Other allocated costs',
    app: 'Real market data',
    reason: 'Round 1: a Market receipt names its execution and data and has no allocation pools; no amount is invented.',
  },
  ...['Market data older than 5 seconds', 'Shares held without a confirmed stop', 'Live authority expires'].map(
    (label, i): AttrDeviation => ({
      id: ['guard-live-stale-data-locked', 'guard-live-uncovered-shares-locked', 'guard-live-authority-expiry-locked'][i]!,
      kind: 'attr',
      routes: ['guard'],
      book: 'live',
      selector: `button.switch[aria-label="${label}"]`,
      attr: 'disabled',
      ref: null,
      app: '',
      reason: 'The live book refuses to switch this guard off (the server answers 422), so the switch is disabled.',
    }),
  ),
  {
    id: 'room-live-run-source',
    kind: 'text',
    routes: ['room'],
    book: 'live',
    ref: 'L-2001 · Event continuation v3 · Live · event-driven equities · you review each order · simulated live broker',
    app: 'L-2001 · Event continuation v3 · Live · event-driven equities · you review each order · live broker account',
    reason: 'Live orders go to the real live account; nothing is simulated.',
  },
  {
    id: 'room-live-gate-notice',
    kind: 'text',
    routes: ['room'],
    book: 'live',
    ref: 'Live trading is locked. Finish live access setup first.',
    app: 'Live trading is locked: choose a live broker connection.',
    reason: 'The server names the first live-access step that is still missing; the reference words every case the same.',
  },
  {
    id: 'room-live-review-footnote',
    kind: 'behaviour',
    routes: ['room'],
    book: 'live',
    where: 'Review live order dialog footnote',
    ref: 'This prototype simulates the broker. No real order is sent.',
    app: 'Approving sends a real order to your live broker account.',
    reason: 'With live access unlocked the order is real.',
  },
  {
    id: 'room-developer-event-json',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'opened transcript row, Developer event block (a `pre` of JSON)',
    ref: '"source": "synthetic"',
    app: '"event_id"',
    reason: 'The app shows the real event envelope the server stored; the reference invents a shorter synthetic one.',
  },
  {
    id: 'room-live-gateway-source',
    kind: 'behaviour',
    routes: ['room'],
    book: 'live',
    where: 'opened gateway transcript row in the live book, Source row',
    ref: 'Local broker simulator',
    app: 'Broker gateway',
    reason: 'In the live book the gateway is the live broker, not the local simulator.',
  },
  {
    id: 'mandate-gap-stress-help',
    kind: 'behaviour',
    routes: ['mandates'],
    book: 'both',
    where: 'Create mandate dialog, Gap stress limit field help',
    ref: 'Example: 40 shares gapping to $48.90 lose $46.60.',
    app: 'Largest loss you accept if a gap fills through the stop.',
    reason: 'The example quoted the mock fixture; the limit is the user input and the figures are server data.',
  },
  {
    id: 'shell-ask-intro',
    kind: 'behaviour',
    routes: 'all',
    book: 'both',
    where: 'Ask the desk dialog intro',
    ref: 'This prototype understands a limited set of questions.',
    app: 'The desk understands a limited set of questions.',
    reason: 'The app is not a prototype.',
  },
  {
    id: 'shell-ask-plan-bound',
    kind: 'behaviour',
    routes: 'all',
    book: 'both',
    where: 'Ask planEdit answer for an out-of-range or off-grid price',
    ref: 'Here is the proposal with the stop at <b>$49.95</b>:',
    app: 'is outside the range this plan allows',
    reason: 'Rulings §1: never clamp silently. The answer says the price is out of range or off the grid, then shows the bound or nearest level labelled as such.',
    covered: 'apps/desk-web/src/__tests__/shell/ask-answer.test.tsx',
  },
  {
    id: 'shell-ask-noise-threshold',
    kind: 'behaviour',
    routes: 'all',
    book: 'both',
    where: 'Ask chip "Move the stop to 49.60"',
    ref: 'No agent objects to this change.',
    app: 'Technical analyst:',
    reason: 'A’s STOP_INSIDE_RECENT_RANGE uses the fixture bars’ real threshold (49.54); the mock uses 49.60.',
    covered: 'apps/desk-web/src/__tests__/shell/ask-answer.test.tsx',
  },
  {
    id: 'shell-ask-t2-advisory-text',
    kind: 'behaviour',
    routes: 'all',
    book: 'both',
    where: 'Ask planEdit (target) issue texts',
    ref: 'pulls the score toward the runner-up.',
    app: 'A final target of',
    reason: 'The texts are the server’s TARGET2_BELOW_MODEL / TARGET2_BEYOND_MODEL rule templates (A §5), not the mock’s fixture sentences.',
    covered: 'apps/desk-web/src/__tests__/shell/ask-answer.test.tsx',
  },
  {
    id: 'shell-ask-entry-working',
    kind: 'behaviour',
    routes: 'all',
    book: 'both',
    where: 'Ask worst case with an entry order working and 0 fills (no reference state)',
    ref: 'Nothing is at risk. No shares are held and no order is working in the paper book.',
    app: 'the entry order is working.',
    reason: 'The reference sentence would be untrue; the wording reuses the desk’s.',
    covered: 'apps/desk-web/src/__tests__/shell/ask-answer.test.tsx',
  },
  {
    id: 'shell-ask-pause-only',
    kind: 'behaviour',
    routes: 'all',
    book: 'both',
    where: 'Ask "Pause all entries" button when everything is already paused',
    ref: 'resumes when everything is paused',
    app: 'pauses only',
    reason: 'A button labelled Pause must not resume.',
    covered: 'apps/desk-web/src/__tests__/shell/ask-invariants.test.tsx',
  },
  {
    id: 'shell-ask-read-failed',
    kind: 'behaviour',
    routes: 'all',
    book: 'both',
    where: 'Ask answer when a read fails (no reference state)',
    ref: '(no reference state)',
    app: 'The request failed.',
    reason: 'Reads can fail; the answer is the common error text with no actions, never a $0.00.',
    covered: 'apps/desk-web/src/__tests__/shell/ask-answer.test.tsx',
  },
  {
    id: 'shell-ask-symbol',
    kind: 'behaviour',
    routes: 'all',
    book: 'both',
    where: 'Ask skip and strategy branches',
    ref: 'KITE',
    app: 'the current run’s symbol',
    reason: 'The mock hardcodes KITE; same output on the fixture.',
    covered: 'apps/desk-web/src/__tests__/shell/ask-router.test.ts',
  },
  {
    id: 'shell-ask-market-news',
    kind: 'behaviour',
    routes: 'all',
    book: 'both',
    where: 'Ask news intro for a Market run (no reference state)',
    ref: 'issuer release',
    app: 'vendor-reported news item',
    reason: 'Rulings §5: no UI-composed text calls vendor news an issuer release or confirmed.',
    covered: 'apps/desk-web/src/__tests__/shell/ask-vendor-wording.test.tsx',
  },
  {
    id: 'shell-ask-news-source',
    kind: 'behaviour',
    routes: 'all',
    book: 'both',
    where: 'Ask news answer, each item’s source line',
    ref: 'Issuer newsroom · original release · 09:58:12 ET',
    app: 'Issuer newsroom · synthetic feed · 09:58:12 ET',
    reason: 'Rulings §2: the server sends the source name only; the suffix comes from the card’s verification through the closed map.',
    covered: 'apps/desk-web/src/__tests__/shell/ask-vendor-wording.test.tsx',
  },
  {
    id: 'shell-ask-empty-states',
    kind: 'behaviour',
    routes: 'all',
    book: 'both',
    where: 'Ask challenger, strategy and cost answers before the run has that record (no reference state)',
    ref: '(no reference state)',
    app: 'The Challenger has raised no objection on this run yet.',
    reason: 'The mock always has a dissent, a chosen strategy and a run; the app says when the record is not there yet instead of inventing one.',
    covered: 'apps/desk-web/src/__tests__/shell/ask-answer.test.tsx',
  },
  {
    id: 'strategy-version-label',
    kind: 'behaviour',
    routes: 'all',
    book: 'both',
    where: 'every "Event continuation v{n}" label (desk subtitle, strategy answer, room cards); masked by the normalizer rule `strategy-version`',
    ref: 'Event continuation v3',
    app: 'Event continuation v5',
    reason: 'Rulings §13: the Target 2 strategy is event-continuation@5, so the app prints v5 where the reference prints v3.',
    covered: 'apps/desk-web/e2e/10-normalizer.spec.ts',
  },
  {
    id: 'desk-loss-headroom',
    kind: 'behaviour',
    routes: ['desk'],
    book: 'both',
    where: 'Desk strip daily-loss headroom when the summary has no daily_loss (no reference state)',
    ref: '$100.00',
    app: '—',
    reason: 'Server value; a missing limit is not $0.00 (R5-10). Replaces desk-daily-loss-empty.',
    covered: 'apps/desk-web/src/__tests__/desk/strip.test.tsx',
  },
  {
    id: 'desk-market-valuation',
    kind: 'behaviour',
    routes: ['desk'],
    book: 'both',
    where: 'Desk strip, the slot after the Loss headroom today stat, with market_valuation (no reference state: the reference strip ends with Loss headroom today); the stat reads {n} Market lot(s), and Not yet receipted / {n} Market trade(s) follows when trades lack a final receipt',
    ref: 'Loss headroom today',
    app: 'Carried at cost',
    reason: 'FIX-MKT2: a Market lot without a fresh mark is carried at cost, and unreceipted Market trades are not in the net yet; the disclosure survives the KPI removal with existing classes.',
    covered: 'apps/desk-web/src/__tests__/desk/strip.test.tsx',
  },
  {
    id: 'desk-reset-label',
    kind: 'behaviour',
    routes: ['desk'],
    book: 'both',
    where: 'Desk daily-loss footer (v3)',
    ref: ' · resets 16:00 ET',
    app: null,
    reason: 'The v8 strip has no footer.',
    covered: 'apps/desk-web/src/__tests__/desk/strip.test.tsx',
  },
  {
    id: 'desk-partial-alert-pref',
    kind: 'behaviour',
    routes: ['desk'],
    book: 'both',
    where: 'Desk queue, unprotected partial fill (v8 does not gate it either; the difference is from v3’s gated attention row)',
    ref: 'Shares held without a confirmed stop',
    app: 'Shares held without a confirmed stop (also when show_exposure_alerts is false)',
    reason: 'A safety item; show_exposure_alerts no longer gates it.',
    covered: 'apps/desk-web/src/__tests__/desk/behaviour.test.tsx',
  },
  {
    id: 'desk-partial-copy',
    kind: 'behaviour',
    routes: ['desk'],
    book: 'both',
    where: 'Desk queue, unprotected partial-fill item copy',
    ref: '16 KITE held · 0 confirmed protected / The stop order is waiting on the gateway. 24 shares are still working at $50.05.',
    app: '{held_qty} {symbol} held · {confirmed_protective_qty} confirmed protected / …{working_qty} shares are still working at {working_limit_price}. (second sentence omitted when working_qty is 0)',
    reason: 'Server data.',
    covered: 'apps/desk-web/src/__tests__/desk/behaviour.test.tsx',
  },
  {
    id: 'desk-allclear-guard',
    kind: 'behaviour',
    routes: ['desk'],
    book: 'both',
    where: 'Desk all-clear card',
    ref: 'Nothing needs you right now.',
    app: 'Loading… / Something may need you. Refreshing…',
    reason: 'No false all-clear (rulings §3): the card also needs both reads loaded, matching watermarks and counts.',
    covered: 'apps/desk-web/src/__tests__/desk/behaviour.test.tsx',
  },
  {
    id: 'desk-rationale',
    kind: 'behaviour',
    routes: ['desk'],
    book: 'both',
    where: 'Desk "why" list behind the proposal',
    ref: 'Release verified. / Spread checked. / Downside estimated. / Strategy selected.',
    app: 'The crew\'s reasons are not in the record yet.',
    reason: 'RunSnapshot.rationale_seqs drives it; Market runs emit no fixture titles and no title matching is allowed (rulings §3).',
    covered: 'apps/desk-web/src/__tests__/desk/rationale.test.tsx',
  },
  {
    id: 'desk-subtitle-strategy',
    kind: 'behaviour',
    routes: ['desk'],
    book: 'both',
    where: 'the "Why the crew wants this trade" subtitle',
    ref: 'R-1042 · KITE · Event continuation v3',
    app: 'R-1042 · KITE · Event continuation v5',
    reason: 'Server data.',
    covered: 'apps/desk-web/src/__tests__/desk/rationale.test.tsx',
  },
  {
    id: 'desk-next-trigger-null',
    kind: 'behaviour',
    routes: ['desk'],
    book: 'both',
    where: 'the Next triggers list in "What the crew is watching", when the server sends null',
    ref: 'Until 10:15 ET',
    app: '—',
    reason: 'The contract allows null.',
    covered: 'apps/desk-web/src/__tests__/desk/watch.test.tsx',
  },
  {
    id: 'desk-mandates-card',
    kind: 'behaviour',
    routes: ['desk'],
    book: 'both',
    where: 'v3 desk Mandates card',
    ref: 'Active mandates',
    app: null,
    reason: 'Follows v8.',
    covered: 'apps/desk-web/src/__tests__/desk/behaviour.test.tsx',
  },
  {
    id: 'desk-crewfeed',
    kind: 'behaviour',
    routes: ['desk'],
    book: 'both',
    where: 'v3 desk crew feed',
    ref: 'What the crew just said',
    app: null,
    reason: 'Follows v8.',
    covered: 'apps/desk-web/src/__tests__/desk/behaviour.test.tsx',
  },
  {
    id: 'desk-plan-reset-run',
    kind: 'behaviour',
    routes: ['desk'],
    book: 'both',
    where: 'Desk plan reset with several decisions queued',
    ref: 'Reset to the crew’s plan',
    app: 'Reset to the crew’s plan, scoped to its card’s decision',
    reason: 'Mock bug with several decisions queued; the reset acts on the decision the card shows (C’s draft store).',
    covered: 'apps/desk-web/src/__tests__/desk/behaviour.test.tsx',
  },
  {
    id: 'desk-resume-mandate-arg',
    kind: 'behaviour',
    routes: ['desk'],
    book: 'both',
    where: 'Desk queue, paused-mandate item, "Resume entries" button data-arg',
    ref: 'm1',
    app: '00000000-0000-4000-8000-000000000010',
    reason: 'The mock keys mandates m1, m2, …; the app passes the server’s mandate id. data-* is mechanism and is not compared by the skeleton run.',
    covered: 'apps/desk-web/src/__tests__/desk/desk.test.tsx',
  },

  {
    id: 'room-plan-text-not-rewritten',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'transcript, thoughts, dissents, evidence and the "close below" bullet after a plan change',
    ref: 'planText rewrites recorded text',
    app: 'recorded text keeps the crew values',
    reason: 'The trace is append-only (rulings §1); only the call card, ladder, chart and review dialog show the draft.',
    covered: 'apps/desk-web/src/__tests__/room/callcard.test.tsx',
  },
  {
    id: 'room-plan-draft-session',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'an unapproved plan change',
    ref: 'r.plan persists in localStorage',
    app: 'sessionStorage key desk.planDraft:{decision_id}:{proposal_digest}',
    reason: 'An unapproved draft is not a server fact.',
    covered: 'apps/desk-web/src/__tests__/room/negotiation-store.test.ts',
  },
  {
    id: 'room-plan-grid-error',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'plan grid fetch failure (no reference state)',
    ref: '(no reference state)',
    app: 'Plan options are unavailable right now. (Notice bad with the server message; no handles)',
    reason: 'The grid is server data; handles are hidden and the crew approval stays allowed.',
    covered: 'apps/desk-web/src/__tests__/room/negotiation.test.tsx',
  },
  {
    id: 'room-plan-not-editable',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'a pending decision the server will not let the person edit (no reference state)',
    ref: '(no reference state)',
    app: 'This proposal is no longer pending. (dim line with not_editable_reason)',
    reason: 'The server can refuse edits on a pending decision; no handles are drawn.',
    covered: 'apps/desk-web/src/__tests__/room/negotiation.test.tsx',
  },
  {
    id: 'room-plan-draft-cleared',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'the grid moved under a draft (no reference state)',
    ref: '(no reference state)',
    app: 'The crew’s plan changed. Your change was cleared.',
    reason: 'The draft no longer matches the server grid.',
    covered: 'apps/desk-web/src/__tests__/room/negotiation.test.tsx',
  },
  {
    id: 'room-plan-no-target2',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'Target 2 drag handle for a strategy without a second target',
    ref: 'the T2 handle is always present',
    app: 'only the Stop handle',
    reason: 'Real exit policy: absent when bounds.target2 is null.',
    covered: 'apps/desk-web/src/__tests__/room/negotiation.test.tsx',
  },
  {
    id: 'room-plan-reward-rest',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'third .rr segment when rest_kind is not target2',
    ref: '+{t2} at T2',
    app: '−$24.80 · +$18.00 at T1 · +$8.55 on the trailing exit',
    reason: 'The trailing exit is the true rest leg.',
    covered: 'apps/desk-web/src/__tests__/room/negotiation.test.tsx',
  },
  {
    id: 'room-live-review-target2',
    kind: 'behaviour',
    routes: ['room'],
    book: 'live',
    where: 'Review live order dialog with a plan change',
    ref: '(no Target 2 row)',
    app: 'Target 2 $51.15',
    reason: 'The user must see every term they changed.',
    covered: 'apps/desk-web/src/__tests__/room/use-call-card.test.tsx',
  },
  {
    id: 'room-plan-noise-threshold',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'a stop of 49.60',
    ref: 'no objection (mock threshold 49.60)',
    app: 'Technical analyst: A stop at $49.60 sits inside the range of the last ten candles. Ordinary noise could trigger it before the thesis plays out.',
    reason: 'A’s threshold is the lowest low of the 10 bars to the proposal bar (49.54); the vote count changes with it.',
    covered: 'apps/desk-web/src/__tests__/room/negotiation.test.tsx',
  },
  {
    id: 'room-plan-t2-advisory-text',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'Target 2 advisory texts',
    ref: 'and pulls the score toward the runner-up.',
    app: 'A final target of $51.20 is beyond the move the model supports. It may not fill before the 10:23 ET time limit.',
    reason: 'Rust templates, rendered as is.',
    covered: 'apps/desk-web/src/__tests__/room/callcard.test.tsx',
  },
  {
    id: 'room-t2-exit-marker',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'Target 2 fill on the chart (no reference state)',
    ref: '(no reference state)',
    app: 'Exit · target 2 · 15 @ 51.18',
    reason: 'Real final target (rulings §7); green mk-t1 styling.',
    covered: 'apps/desk-web/src/__tests__/room/t2-fill.test.tsx',
  },
  {
    id: 'room-t2-ladder-filled',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'ladder after Target 2 fills (no reference state)',
    ref: '(no reference state)',
    app: 'Target 2 · sell 15 ✓',
    reason: 'Real final target (rulings §7).',
    covered: 'apps/desk-web/src/__tests__/room/t2-fill.test.tsx',
  },
  {
    id: 'room-t2-history',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'history card after Target 2 fills (no reference state)',
    ref: 'The crew manages exits under Plan v',
    app: 'Target 2 filled at 10:22 ET.',
    reason: 'Real final target (rulings §7).',
    covered: 'apps/desk-web/src/__tests__/room/t2-fill.test.tsx',
  },
  {
    id: 'room-plan-draft-pending-grid',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'a stored draft with no grid loaded yet (no reference state)',
    ref: '(no reference state)',
    app: 'Approve disabled until the grid resolves the draft',
    reason: 'A draft is never silently replaced by the crew terms.',
    covered: 'apps/desk-web/src/__tests__/room/negotiation.test.tsx',
  },
  {
    id: 'room-call-standby-count',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'call card standby count',
    ref: '2 on standby',
    app: '{k} on standby, counted from votes',
    reason: 'Server data from votes.',
    covered: 'apps/desk-web/src/__tests__/room/callcard.test.tsx',
  },
  {
    id: 'room-call-standing-summary',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'call card, the standing Challenger line (masked in the structure run by the normalizer rule `standing-summary`)',
    ref: 'Challenger: a stop can fill below its trigger. Sized so the gap case stays inside your limit.',
    app: 'Challenger: {RoomDissent.summary}',
    reason: 'Rulings §19: the line is the server’s recorded Challenger summary, not the mock’s fixed sentence (the room tests normalise the reference side in __tests__/room/shared.ts).',
    covered: 'apps/desk-web/src/__tests__/room/callcard.test.tsx',
  },

  {
    id: 'room-evidence-total',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'Evidence view header, Recorded so far',
    ref: 'N of 27',
    app: 'N',
    reason: 'The server sends the cards recorded so far, not a total; the UI does not invent one (rulings §2).',
    covered: 'apps/desk-web/src/__tests__/room/views/parity-v8.test.tsx',
  },
  {
    id: 'room-evidence-source-market',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'Evidence card source line, Market run (no reference state)',
    ref: 'synthetic feed',
    app: 'vendor-reported',
    reason: 'Market news is vendor data and never issuer-confirmed; the suffix comes from the card’s verification (rulings §2).',
    covered: 'apps/desk-web/src/__tests__/room/views/evidence.test.tsx',
  },
  {
    id: 'room-crew-thought-handoff-copy-real',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'Crew and side "What the crew is thinking" text and Handoffs labels on the real stack (the mock server serves the reference copy)',
    ref: 'Verify the release',
    app: 'Release verified',
    reason: 'A §4.4/§5.4: thoughts are the events’ summaries and handoffs are projected from the trace; the UI invents no copy.',
    covered: 'apps/desk-web/src/__tests__/room/views/crew.test.tsx',
  },
  {
    id: 'room-evidence-body-empty',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'Evidence card of a vendor headline (no reference state)',
    ref: 'Second wire rewrite of the same release. Adds only the pre-move price indication.',
    app: null,
    reason: 'Article bodies are not stored; only the headline is shown.',
    covered: 'apps/desk-web/src/__tests__/room/views/evidence.test.tsx',
  },
  {
    id: 'room-crew-you-approved-time',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'Crew view, You row (on the fixture the approval row is 10:10, so the text is the same)',
    ref: 'You approved the order at 10:10.',
    app: 'You approved the order at {HH:MM of the approval row}.',
    reason: 'The reference hardcodes the fixture time; the app uses the run’s own approval time (same value on the fixture).',
    covered: 'apps/desk-web/src/__tests__/room/views/crew.test.tsx',
  },
  {
    id: 'room-crew-market-no-scrub',
    kind: 'behaviour',
    routes: ['room'],
    book: 'both',
    where: 'Crew view controls, Market run',
    ref: 'Replay position',
    app: null,
    reason: 'Same as room-market-no-controls, in the Crew view.',
    covered: 'apps/desk-web/src/__tests__/room/views/crew.test.tsx',
  },
  {
    id: 'receipt-provisional',
    kind: 'behaviour',
    routes: ['receipts', 'orders'],
    book: 'both',
    where: 'receipt dialog, receipts archive and orders journal for a receipt whose fees or model charges are not booked yet (no reference state: every reference receipt shows only its status pill)',
    ref: '(status pill only)',
    app: '<span class="pill warn">Provisional</span> next to the status pill; dialog line: Final figures arrive when pending fees and model charges are booked.',
    reason: 'Rulings §20: a receipt is provisional until pending fees and model charges are booked; it must not read as final. An open dialog re-reads on a newer receipt revision.',
    covered: 'apps/desk-web/src/__tests__/book/receipt-provisional.test.tsx',
  },
  {
    id: 'live-locked-reason',
    kind: 'behaviour',
    routes: ['desk', 'room'],
    book: 'live',
    where: 'the live book while locked: the call card gate notice on the desk and in the room (masked in the structure run by the normalizer rule `live-locked-reason`)',
    ref: 'Live trading is locked. Finish live access setup first.',
    app: 'Live trading is locked: choose a live broker connection.',
    reason: 'The server names the first live-access step that is still missing; the reference words every case the same.',
    covered: 'apps/desk-web/e2e/10-normalizer.spec.ts',
  },
  {
    id: 'strategy-score-unscored',
    kind: 'behaviour',
    routes: ['strategies'],
    book: 'both',
    where: 'Strategy library: the Observed score stat of a version with no scored run, and its strategy card note and Instrument row (masked by maskUnscoredScores / maskUnscoredNotes, only where the app shows —, an empty note and no Instrument row)',
    ref: '18 bp',
    app: '— (an empty card note, no Instrument row)',
    reason: 'The server returns observed_score_bp null and description "" for event-continuation@5: the description, instrument and observed score come from the version’s latest scored run, no @5 run has been scored, and the score was not refit for Target 2. Showing the reference’s 18 bp, note or instrument would be false; the server owns them.',
    covered: 'apps/desk-web/e2e/10-normalizer.spec.ts',
  },
];

/** Entries the skeleton run applies in a cell. */
export function entriesFor(route: string, env: 'paper' | 'live', table: readonly Deviation[] = DEVIATIONS): Deviation[] {
  return table.filter(
    (d) => d.kind !== 'behaviour' && (d.routes === 'all' || d.routes.includes(route)) && (d.book === 'both' || d.book === env),
  );
}

const cell = (s: string) => s.replace(/\|/g, '\\|').replace(/\n/g, ' ');
const code = (s: string) => '`' + s.replace(/`/g, "'") + '`';

function referenceOf(d: Deviation): string {
  if (d.kind === 'text') return `text ${code(d.ref)}`;
  if (d.kind === 'attr') return `${code(d.selector)} ${d.ref === null ? `has no ${code(d.attr)}` : `${code(d.attr + '=' + d.ref)}`}`;
  if (d.kind === 'remove') return `${code(d.selector)}${d.hasText ? ` with text ${code(d.hasText)}` : ''}`;
  return `${d.where}: ${code(d.ref)}`;
}
function appOf(d: Deviation): string {
  if (d.kind === 'text') return `text ${code(d.app)}`;
  if (d.kind === 'attr') return d.app === null ? `no ${code(d.attr)}` : d.app === '' ? `${code(d.attr)} present` : `${code(d.attr + '=' + d.app)}`;
  if (d.kind === 'remove') return 'element absent';
  return d.app === null ? 'absent' : code(d.app);
}

export function routeOf(d: Deviation): string {
  const r = d.routes === 'all' ? 'all (shell)' : d.routes.join(', ');
  return d.book === 'both' ? r : `${r} (${d.book} book)`;
}

export const DEVIATIONS_HEADER = `# Deliberate differences from the Ennead reference

Reference: \`docs/design/ennead-v8-reference.html\` (Ennead_8; Ennead_3 and Ennead_7 are kept unmodified as history),
served unmodified by \`apps/desk-web/e2e/global-setup.ts\`.
Vector-era deviations are retired with the Vector baselines in \`tests/ui-parity/retired-vector/DEVIATIONS.vector.md\`.

**Generated from \`apps/desk-web/e2e/deviations.ts\`: edit that file, then run \`node tests/ui-parity/gen-deviations.mjs\`.**
The normalizer project fails when this file and the table disagree.

How a row is treated: the structural run applies each row's replacement to the reference (skeleton, boxes and
screenshot) before comparing, and fails a cell in which a row matches nothing in the reference (a stale row).
Rows of kind \`behaviour\` (dialogs, palette, status lines) are asserted by the flow specs on both sides.
Nothing else is masked. The volatile values the DOM comparison always ignores (clock, ids, timestamps, money) are not
deviations; they are listed in \`apps/desk-web/e2e/normalize.ts\`.

`;

export function renderDeviationsMarkdown(table: readonly Deviation[] = DEVIATIONS): string {
  const rows = table.map(
    (d) => `| ${cell(d.id)} | ${cell(routeOf(d))} | ${cell(d.kind)} | ${cell(referenceOf(d))} | ${cell(appOf(d))} | ${cell(d.reason)} |`,
  );
  return DEVIATIONS_HEADER + ['| id | route | kind | reference | app | reason |', '|---|---|---|---|---|---|', ...rows].join('\n') + '\n';
}
