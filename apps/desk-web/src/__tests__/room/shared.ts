/** Normalisation replacements shared by the parity tests: the listed deviations from the reference. */

/** event ids are sequence numbers on the server and bar*100+n in the reference */
export const EVENT_IDS: [RegExp, string][] = [
  [/data-arg="[\d.]+" data-do="feedOpen" data-eid="[\d.]+"/g, 'data-do="feedOpen"'],
  [/(R|L)-\d{4}-\d+/g, '$1-ID'],
  // deviation: the developer event is the real envelope; the mock invents a shorter one
  [/<pre>[\s\S]*?<\/pre>/g, '<pre>JSON</pre>'],
];

/** run options carry the run id (a UUID on the server, the display id in the reference) */
export const RUN_VALUES: [RegExp, string][] = [[/value="[0-9a-f]{8}-[0-9a-f-]{27}"/g, 'value="RUN"'], [/value="[RL]-\d{4}"/g, 'value="RUN"']];

/** deviation: the risk bar's label states each amount; the mock sums two of them (UI money arithmetic is not allowed) */
export const RR_LABEL: [RegExp, string][] = [[/aria-label="Planned loss [^"]*" class="rr"/g, 'class="rr"']];

/** deviation (copy): the live book is no longer simulated */
export const LIVE_COPY: [RegExp, string][] = [[/simulated live broker/g, 'live broker account']];

/** deviation: the contract gives the current phase no end (it runs to the bar reached); the reference knows the whole phase */
export const CURRENT_PHASE: [RegExp, string][] = [
  [/(class="phase cur"[^>]*?style="left:[\d.]+%;)width:[\d.]+%/g, '$1width:X'],
  [/(class="phase cur"[^>]*><span><i style=")width:[\d.]+%/g, '$1width:X'],
];

/** the reference's own "You approved" row carries a stray "q" as its detail; the rows of the user's actions are not compared */
export const YOU_ROWS: [RegExp, string][] = [[/<button[^>]*class="fi[^"]*"[^>]*>(?:(?!<\/button>).)*?class="who"[^>]*>You<(?:(?!<\/button>).)*?<\/button>/g, '']];

/** the reference leaves a stale `left` on a band it has hidden again */
export const HIDDEN_BANDS: [RegExp, string][] = [[/(<i class="band" hidden="" id="(?:hover|lane)Band")[^>]*>/g, '$1>']];

/**
 * deviation room-call-standing-summary: the standing objection is the server's `RoomDissent.summary` (the mock world's
 * "a stop can fill below its trigger"); the reference hard-codes a longer sentence
 */
export const STANDING_SUMMARY: [RegExp, string][] = [
  [/(<b>Challenger:<\/b> a stop can fill below its trigger)\. Sized so the gap case stays inside your limit\./g, '$1'],
];

export const BOTH: [RegExp, string][] = [...HIDDEN_BANDS, ...YOU_ROWS, ...EVENT_IDS, ...RUN_VALUES, ...RR_LABEL, ...CURRENT_PHASE];
/** deviation strategy-version-label (rulings §13): the Target 2 strategy is @5, so the app prints v5 where the reference prints v3 */
export const STRATEGY_V5: [RegExp, string][] = [[/Event continuation v5/g, 'Event continuation v3']];

/** deviations room-chart-strategy-label and room-exit-cause-marker: the chart's strategy label and the summary's strategy and close */
export const CHART_STRATEGY: [RegExp, string][] = [
  [/<div class="mk ov k-plan plain mk-v1" style="left:6px;top:calc\(100% - 42px\)">[^<]*<\/div>/g, ''],
  [/(aria-label="[^"]*?)Strategy [^."]+\. (?:Closed by [^"]*? ET\. )?/g, '$1'],
];

export const APP_ONLY: [RegExp, string][] = [...STRATEGY_V5, ...CHART_STRATEGY];
export const REF_ONLY: [RegExp, string][] = [...LIVE_COPY, ...STANDING_SUMMARY];
