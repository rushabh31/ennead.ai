/** User-visible strings of the shell and the signed-out desk (route names live in routes.ts). */
export const copy = {
  common: {
    unreachable: 'Could not reach the local desk. Check that it is running.',
    requestFailed: 'The request failed.',
    /** a read the server rate-limited (429): it is retried by itself */
    readLimited: (seconds: number) => `The desk is receiving too many requests. Retrying in ${seconds} s.`,
    /** a person's action the server rate-limited (429): nothing was done, the same request can be sent again */
    actionLimited: (seconds: number) =>
      `The desk is receiving too many requests, so this was not done. Try again in ${seconds} s; the retry is the same request.`,
    /** the stale-data notice while reads are rate-limited */
    staleLimited: (at: string, seconds: number) =>
      `Too many requests: showing data from ${at}. Retrying in ${seconds} s.`,
    /** a re-read failed while older data is on screen */
    staleFailed: (message: string, at: string) => `Could not refresh: ${message} Showing data from ${at}.`,
    unknownLive: 'The live access state could not be read, so it is unknown. Retrying.',
    readingLive: 'Reading the live access state.',
  },
  shell: {
    skip: 'Skip to content',
    brand: 'Ennead AI',
    brandHome: 'Ennead AI home',
    /** the phone header's brand link: the mock's static markup says "Ennead home" (reference line 692) */
    mbrandHome: 'Ennead home',
    mainNav: 'Main navigation',
    screens: 'Screens',
    quickNav: 'Quick navigation',
    shortcut: 'Ctrl K',
    allScreens: 'All screens',
    more: 'More',
    closeDialog: 'Close dialog',
    environment: 'Environment',
    paper: 'Paper',
    live: 'Live',
    crewOnWatch: 'Crew on watch',
    liveStripWord: 'LIVE',
    liveStrip: 'You are in the live book. Orders you approve here go to your live broker account once live access is unlocked.',
    lockedTitle: 'Live trading is locked',
    liveVenueNotReady: 'Live venue not ready: new entries blocked; stops and exits still route.',
    liveExitsOnly:
      'Live trading is off. The desk is only closing your open live position: stops and exits route, no new entries.',
    liveUnprotected:
      'A live position is not fully protected by its stop. New entries are blocked; the desk is placing the stop again and exits still route.',
    liveBaselineDrift:
      'The live account no longer matches what it held when you unlocked. New entries are blocked; stops and exits still route.',
    liveForeignHolding:
      'The live account holds a position the desk did not open. The desk does not manage it; new entries are not blocked by this notice.',
    liveExposureFlagOff:
      'Live trading is off at the operator while the live account still holds exposure. Only stops and exits route.',
    goLiveBaseline: 'Account at GO LIVE',
    liveRunLocked: 'Live trading is off. The desk is only closing your open live position, so new live runs are locked.',
    liveTestBuild: 'Test build: live venue is a local stub.',
    liveEgressOff: 'Live egress is disabled. This halts every order, stops and exits included.',
    goLiveExitsOnly: 'Live trading is switched off at the operator. The desk is only closing your open live position, so unlocking stays locked until the operator turns it back on.',
    lockedBody:
      'Every screen works the same here, but nothing can be started or approved until you finish live access setup.',
    lockedCta: 'Set up live access',
    initials: 'RP',
    user: 'Rushabh',
    install: 'Personal workspace',
    workspace: 'Ennead workspace',
    toastPaper: 'Paper book · simulated cash',
    toastLive: 'Live book · same screens, same controls',
    signIn: 'Open the setup link printed by deskctl init to sign in.',
  },
  /** Ask the desk (mock `askRender`, `askAnswer`, `ASK_CHIPS`) */
  ask: {
    title: 'Ask the desk',
    button: 'Ask the desk',
    /** deviation `shell-ask-intro`: the app is not a prototype */
    intro: 'Answers are built from the recorded evidence of the current run. The desk understands a limited set of questions.',
    label: 'Ask the desk',
    placeholder: 'Ask about this trade, or type a screen name',
    submit: 'Ask',
    chips: [
      'What needs me?',
      'Show me the news behind this',
      'What is my worst case right now?',
      'Why did you skip VLTA?',
      'Why this strategy?',
      'What did the Challenger say?',
      'How much have the models cost?',
      'Move the stop to 49.60',
    ],
    applied: 'Applied to the proposal. Review it before you approve.',
    paused: 'New entries paused. Open positions keep their protection.',
    pauseReason: 'Paused all new entries from Ask the desk',
    // answers
    notPending: (id: string, status: string) =>
      `The plan can only be changed by you while a proposal is waiting. ${id} is ${status.toLowerCase()}.`,
    noTarget2: 'This plan has no second target.',
    noObjection: 'No agent objects to this change.',
    worstNote: 'A stop can fill below its trigger, so the second line is the honest worst case in this model.',
    nothingYet: 'Nothing is at risk yet. If you approve the proposal as it stands:',
    entryWorking: (sym: string) => `Nothing is at risk yet. ${sym} is in play, the entry order is working.`,
    nothingAtRisk: (book: string) => `Nothing is at risk. No shares are held and no order is working in the ${book} book.`,
    noNews: 'No news has been recorded for this run yet.',
    nothingNeeds: 'Nothing needs you right now.',
    costNote: 'Model spend is subtracted on the receipt, so net results already include it.',
    flatten: (n: string, sym: string) =>
      `You hold ${n} ${sym}. Flattening sells all of it at market on the next candle. I will show you the terms first.`,
    nothingToFlatten: 'There is nothing to flatten. No shares are held.',
    pause: (book: string) => `Pausing stops new entries on every mandate in the ${book} book. Open positions keep their stops.`,
    refuse: 'I cannot approve or decline for you. That decision is always yours.',
    hereYouGo: 'Here you go:',
    help: 'I can answer from this run’s recorded evidence: what needs you, your worst case, why a name was skipped, why this strategy, what the Challenger said, and model costs. I can also prepare a stop or target change for you to apply.',
    noRun: 'There is no run in this book yet.',
    noDissent: 'The Challenger has raised no objection on this run yet.',
    noStrategy: 'The crew has not chosen a strategy for this run yet.',
  },
  status: {
    title: (session: string, age: number, available: string, approvals: number, connection: string) =>
      `Market session: ${session} · Data age: ${age} s · Available allocation: ${available} · Pending approvals: ${approvals} · Connection: ${connection}`,
    session: { regular: 'Regular', closed: 'Closed', synthetic: 'Synthetic' },
    connection: { ok: 'Healthy', degraded: 'Degraded', disconnected: 'Disconnected' },
    stale: (time: string) => 'Market data is stale · last updated ' + time,
    degraded: (detail: string) => 'Connection degraded · ' + detail,
  },
  desk: {
    /** the signed-out desk: no session date can be read, so no demo date is shown either */
    sub: 'Sign in to see today’s market session',
    candles: 'View candle traces',
    newRun: 'New research run',
    newRunTitle: 'Start research run',
  },
  /**
   * Real desk (docs/superpowers/specs/2026-12-02-real-desk-design.md 6.1, 6.2): every sentence the Desk status card,
   * banners, candidate list, forms and empty states show for `GET /v1/accounts/{id}/desk-status` and the discovery
   * scan. Functions of server codes and counts only: the browser computes nothing. Times arrive formatted by the caller
   * from server timestamps. Never "profit", "winning" or a guarantee.
   */
  deskStatus: {
    // row 1: market pill
    marketOpen: 'Market open',
    marketClosed: (opens: string | null) => (opens ? `Market closed · opens ${opens}` : 'Market closed'),
    // row 3: the stage sentence (h2) and its detail (p.muted)
    stage: {
      SETUP_NEEDED: 'Finish setup so the crew can read market data',
      FEED_DOWN: 'Market data is not arriving',
      MARKET_CLOSED: 'The market is closed',
      SCAN_PENDING: 'The crew has not scanned today yet',
      /** `total` of the scan in progress; before the filter (gathering sources) there is no count yet */
      SCANNING: (total: number | null) => (total ? `Scanning ${total} stocks` : 'Gathering stocks to scan'),
      CALIBRATING: (done: number, total: number) => `Calibrating ${done} of ${total}`,
      NO_EDGE: (calibrated: number) => `No trade today: none of ${calibrated} showed an edge`,
      /** NO_EDGE with NO_FOLLOWING_MANDATE: pairs showed an edge, but nothing trades the shortlist */
      NO_EDGE_UNFOLLOWED: (withEdge: number) => `${withEdge} showed an edge but no mandate follows the shortlist`,
      WATCHING: (symbols: string[]) => `Watching ${joinSymbols(symbols)} for an entry`,
      RESEARCHING: (symbol: string) => `The crew is researching ${symbol}`,
      PROPOSAL_READY: (symbol: string) => `A proposal for ${symbol} is waiting for you`,
      ORDER_SENT: (symbol: string) => `The entry order for ${symbol} is sent`,
      IN_POSITION: (symbol: string) => `In position in ${symbol}, the stop is resting`,
      CLOSED: (symbol: string) => `The ${symbol} trade is closed; the receipt is ready`,
      PAUSED: 'New entries are paused',
      LIMIT_REACHED: 'A loss limit is reached; new entries wait for the reset',
    },
    /** WATCHING with nothing to watch (discovery off, no symbols of its own) */
    nothingWatched: "Nothing to watch yet: turn on the crew's shortlist or add a stock under Always include",
    /** the scan summary sentence once a scan finished */
    scanned: (considered: number, calibrated: number, withEdge: number) =>
      `Scanned ${considered}, calibrated ${calibrated}, ${withEdge} showed an edge`,
    detail: {
      SETUP_NEEDED: 'Connect Alpaca with a data key in Broker connections. Nothing trades until market data arrives.',
      FEED_DOWN: 'New entries wait until fresh quotes arrive. Open positions keep their stops.',
      MARKET_CLOSED: (opens: string | null) =>
        opens ? `The crew scans before the next open at ${opens}.` : 'The crew scans before the next open.',
      SCAN_PENDING: (at: string | null) =>
        at ? `The next scan runs at ${at}.` : 'The first scan runs before the next open.',
      SCANNING: 'The crew is gathering prices, volume and spreads, then filters by your rules.',
      CALIBRATING: 'Each candidate is tested on its own history, after costs. This can take a while.',
      NO_EDGE: 'That is the calibration bar doing its job. The crew scans again before the next open.',
      WATCHING: 'The crew waits for a signal on the next bars. Figures are expected, after costs, from history.',
      MANUAL_START: 'The crew found candidates; start a run from the list.',
      RESEARCHING: 'The crew is reading the market and the news before it proposes anything.',
      PROPOSAL_READY: 'Nothing is sent until you approve it.',
      ORDER_SENT: 'The stop is placed as soon as the entry fills.',
      IN_POSITION: 'The crew manages the stop, the trail, the targets and the time stop.',
      CLOSED: 'Figures on the receipt are realized.',
      PAUSED: 'Open positions keep their stops and exits.',
      LIMIT_REACHED: 'Open positions keep their stops and exits.',
    },
    /** `stage_reason` codes */
    reason: {
      NO_DATA_CONNECTION: 'No Alpaca connection with a data key is set up.',
      INGEST_OFF: 'Market data ingest is off on this install.',
      NO_FOLLOWING_MANDATE: "No mandate trades the crew's shortlist. Turn it on in Mandates.",
      DAILY_LOSS_LATCHED: 'The daily loss limit is reached.',
      DRAWDOWN_LATCHED: 'Paused: the drawdown limit was reached.',
      COOLDOWN_ACTIVE: 'Cooling down after a loss before the next entry.',
      ACCOUNT_PAUSED: 'The account is paused.',
      LIVE_DISABLED: 'Live trading is off at the operator.',
      EXITS_ONLY: 'Live trading is off at the operator; only stops and exits route.',
      NO_MODEL_SUPPORT: 'No candidate has calibrated support today.',
      MANUAL_START: 'The crew found candidates; start a run from the list.',
      DEMO_WORKSPACE: 'This desk holds the demo workspace.',
      NO_SYMBOLS_YET: 'No stocks are listed yet; the crew adds them with its first scan.',
      LIVE_LOCKED: 'Live access is locked. Nothing new trades live until you type GO LIVE again.',
      LIVE_REVIEW: 'Live access is set to review every proposal: you approve each live entry.',
      NEEDS_APPROVAL: 'No watched stock has a calibration a person approved for live yet.',
      STILL_WATCHING: 'The crew is still watching the shortlist for another entry today.',
    } as Record<string, string>,
    // row 4: pipeline steps (.asteps)
    steps: ['Scan', 'Calibrate', 'Watch', 'Enter', 'Manage', 'Exit', 'Receipt'],
    /** `lifecycle.step` -> index in `steps` */
    stepIndex: { research: 3, decide: 3, enter: 3, manage: 4, exit: 5, receipt: 6 } as Record<string, number>,
    /** `stage` -> index in `steps` when no run is in flight */
    stageStep: {
      SETUP_NEEDED: 0,
      FEED_DOWN: 0,
      MARKET_CLOSED: 0,
      SCAN_PENDING: 0,
      SCANNING: 0,
      CALIBRATING: 1,
      NO_EDGE: 1,
      WATCHING: 2,
      RESEARCHING: 3,
      PROPOSAL_READY: 3,
      ORDER_SENT: 3,
      IN_POSITION: 4,
      CLOSED: 6,
      PAUSED: 0,
      LIMIT_REACHED: 0,
    } as Record<string, number>,
    // row 5: today's scan in four numbers
    scanEyebrow: "Today's scan · the crew chose these, you set the rules",
    quad: { considered: 'Scanned', passedFilter: 'Passed filters', calibrated: 'Calibrated', withEdge: 'Showed an edge' },
    // row 6: what to do next
    seeCandidates: 'See the candidates',
    editLimits: 'Edit limits',
    openBrokers: 'Open Broker connections',
    // row 7: banners (abnormal states only)
    feedDown: 'Market data is not arriving. New entries wait; open positions keep their stops.',
    feedStale: (age: number) => `Market data is ${age} s old. New entries wait for fresh quotes.`,
    screenerUnavailable: "Alpaca's most-active list is unavailable. The crew scanned the base list and your pins.",
    scanFailed: (error: string | null) =>
      error ? `Today's scan failed: ${error} It is tried again in five minutes.` : "Today's scan failed. It is tried again in five minutes.",
    // row 9: candidate states, skip reasons and filter tabs
    tabs: { all: 'All', eligible: 'Eligible', skipped: 'Skipped' },
    state: { eligible: 'Eligible', skipped: 'Skipped' },
    skip: {
      EXCLUDED_BY_OWNER: 'You excluded it',
      NOT_TRADABLE: 'Not tradable at the broker',
      NO_DATA: 'No price or volume data',
      PRICE_BELOW_MIN: 'Price below your minimum',
      ILLIQUID: 'Too little volume',
      SPREAD_WIDE: 'Spread too wide',
      OVER_CAP: 'Over the watchlist cap',
      NEW_SYMBOL_CAP: 'History is loaded on a later day',
      NOT_CALIBRATED: 'Not calibrated yet',
      selection_failed: 'Did not pass selection on its history',
      LOWER_BOUND_NOT_POSITIVE: 'Expected edge after costs not above zero',
      NO_POSITIVE_SCORE: 'Supported, but its score after costs and risk is not above zero',
      NO_MODEL_SUPPORT: 'Its history does not support the model',
      too_few_trades: 'Too few trades on its history',
      too_few_sessions: 'Trades on too few sessions of its history',
      thin_data: 'Too many missing bars in its history',
      short_span: 'Its trades are bunched in a short span',
      stale: 'No recent trades on its history',
      price_out_of_range: 'Price outside the range one position can hold',
      no_exit_policy: 'No exit resolved on its history',
      LIVE_LOCKED: 'Live access is locked',
      NEEDS_APPROVAL: 'Needs a person to approve its calibration for live',
      suspended: 'Suspended: results diverged from the calibration',
      OVERNIGHT_NOT_PAPER: 'Overnight holds are paper only',
      // missed opportunities (MissedCode): an entry the desk held back and let expire
      SKIPPED_PRICE: 'The ask moved past your entry limit',
      STALE_DATA: 'The quote was too old to send the entry',
      BID_AT_STOP: 'The bid was at or below the stop',
      ENTRY_EXPIRED: 'The entry expired before it could be sent',
    } as Record<string, string>,
    skipOther: (code: string) => `Skipped (${code})`,
    expectedLabel: 'expected, after costs, from history',
    realizedLabel: 'realized',
    inLiveSymbols: 'in your live symbols',
    notInLiveSymbols: 'not in your live symbols',
    // row 11, 13: empty states
    oppsEmpty: 'The crew has not scanned yet. The first scan runs before the next open.',
    watchNone: 'Nothing to watch: no candidate showed an edge after costs. Opportunities shows why each was skipped.',
    roomEmpty: 'No run yet. The crew starts one when a watched stock gives a signal.',
    // row 14: new run on a real workspace
    recordedUnavailable: 'This workspace trades real market data only. Recorded sessions are not available.',
    /** New run dialog on a real workspace whose market universe is still empty */
    newRunNoSymbols: 'No stocks to trade yet: the crew scans before the open, or add one under Always include.',
    // row 15: Broker connections, Alpaca form
    pinsLabel: 'Always include (optional)',
    excludesLabel: 'Never trade',
    discoverySwitch: 'Let the crew find candidates',
    /** Live access, the live limits step: the live connection's shortlist rules, read-only */
    liveShortlist: (on: boolean, pinned: number, excluded: number) =>
      `Crew shortlist: ${on ? 'on' : 'off'}, ${pinned} pinned, ${excluded} excluded`,
    /** Alpaca form on a live connection, and the follow switch of a live mandate: saving re-locks live access */
    relockWarning: 'Saving this changes your live terms and locks live access until you type GO LIVE again.',
    // row 16: Mandates form
    followSwitch: "Trade the crew's shortlist",
    // row 17: live first-use path (advice, never enforced)
    liveFirstUse: (traded: number, recommended: number) =>
      `Recommended: supervise the first ${recommended} live sessions in review mode. ${traded} of ${recommended} so far. This is advice, not a lock.`,
    // row 18: Performance header on a real book
    performanceSub: 'Closed trades · attributed economics in USD',
    // row 19: demo workspace on a paper-broker or live install
    demoOnRealInstall:
      'This desk still shows the demo workspace (recorded session, synthetic prices). See the guide to move to real data.',
  },
};

/** "AAPL", "AAPL and MSFT", "AAPL, MSFT and NVDA" */
function joinSymbols(symbols: string[]): string {
  if (symbols.length <= 1) return symbols[0] ?? '';
  return `${symbols.slice(0, -1).join(', ')} and ${symbols[symbols.length - 1]}`;
}
