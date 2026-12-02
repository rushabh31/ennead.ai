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
    /** the unchanged head of the signed-out desk, where no session date can be read */
    sub: 'Friday, November 20, 2026 · Synthetic market session',
    candles: 'View candle traces',
    newRun: 'New research run',
    newRunTitle: 'Start research run',
  },
};
