/** Static Ennead_8 copy of the Story, Crew and Evidence views (reference `storyMarkup`, `CREW_COLS`, `EV_SECTIONS`, `EV_TYPE`). */
import { tagStyleByLetter } from '../../ui/primitives';
import type { EvidenceCard } from './types';

/** `storyMarkup`'s chapter blurbs, keyed by the server's phase name. An unknown phase gets an empty blurb. */
export const STORY_BLURB: Readonly<Record<string, string>> = {
  Research: 'The crew gathers evidence before anyone talks about a trade.',
  Decide: 'A strategy is chosen, challenged and turned into a sized plan.',
  Enter: 'The order goes out and fills arrive as separate facts.',
  Manage: 'The position is watched against the plan, candle by candle.',
  Exit: 'The position closes and every dollar is reconciled.',
  Blocked: 'A gate stopped the run before a proposal.',
};

/** The five stages of the Crew flow, and the roles in each. */
export const CREW_COLS: readonly (readonly [string, readonly number[]])[] = [
  ['Brief', [0]],
  ['Research', [1, 2, 3]],
  ['Decide', [4, 5, 6]],
  ['Approve and send', [-2, -1]],
  ['Manage and review', [7, 8]],
];

export type CrewState = 'think' | 'tool' | 'wait' | 'answer' | 'done' | 'idle' | 'queued';

/** A Crew node's state word. */
export const CREW_WORD: Readonly<Record<CrewState, string>> = {
  think: 'Thinking',
  tool: 'Using a tool',
  wait: 'Waiting for you',
  answer: 'Answered',
  done: 'Done',
  idle: 'On watch',
  queued: 'Not yet',
};

/** The Evidence sections in their fixed order: `[key, title, sub]`. */
export const EV_SECTIONS = (sym: string): readonly (readonly [string, string, string])[] => [
  ['setup', 'The starting point', 'What every agent was given before forming a view.'],
  ['why', 'Why ' + sym + ', and why now', 'The news itself, and the check that it is one new event.'],
  ['tradable', 'Can it actually be traded?', 'Whether the quoted price is real enough to act on.'],
  ['payoff', 'Is the payoff worth the risk?', 'What similar events did next, after costs, including the bad cases.'],
  ['strategy', 'Why this strategy', 'Every eligible strategy scored the same way.'],
  ['risk', 'What could go wrong', 'The Challenger’s attempt to break the idea.'],
  ['plan', 'Why this size and these levels', 'How the order was sized and where the stop and targets come from.'],
  ['order', 'What happened to the order', 'Acknowledgement, fills and protection, as separate facts.'],
  ['manage', 'Why the plan changed', 'The rules that fired while the position was open.'],
  ['exit', 'Why it ended, and what it made', 'The exit rule and the reconciled result.'],
];

/** Evidence type → tag colour letter. Unknown types are neutral. */
export const EV_TYPE: Readonly<Record<string, string>> = {
  News: 'b',
  Check: 'v',
  Quote: 'n',
  Feature: 'n',
  Model: 'v',
  Score: 'g',
  Scenario: 'a',
  Rule: 'g',
  Broker: 'n',
  Ledger: 'g',
  Snapshot: 'n',
};

/** A card type's tag colours (E's `tagStyleByLetter` over the reference's `TS`). */
export const evTagStyle = (type: string): readonly [string, string] => tagStyleByLetter(EV_TYPE[type] ?? 'n');

/**
 * The provenance suffix of a card's source line: the closed map of rulings §2, the only provenance text the UI
 * composes. No value maps to "issuer" or "confirmed".
 */
export const PROVENANCE: Readonly<Record<string, string>> = {
  synthetic_issuer_release: 'synthetic feed',
  syndication: 'synthetic feed',
  commentary: 'synthetic feed',
  vendor_reported: 'vendor-reported',
  computed: 'desk calculation',
  broker: 'broker report',
  ledger: 'ledger',
  snapshot: 'snapshot',
};

export const provenance = (verification: string | null | undefined): string =>
  (verification != null && Object.prototype.hasOwnProperty.call(PROVENANCE, verification) ? PROVENANCE[verification] : undefined) ??
  'unverified';

export type RunSource = 'fixture' | 'market';

/**
 * A card's suffix (rulings §18 over §2): every card of a fixture run reads `synthetic feed` (the v8 reference);
 * a Market run (or an unknown source) maps the card's own `verification` through the closed map.
 */
export const cardSuffix = (verification: string | null | undefined, runSource?: RunSource | string | null): string =>
  runSource === 'fixture' ? 'synthetic feed' : provenance(verification);

/** `{source} · seen {time} ET · {suffix}`; pass `RunEvidence.run_source`. */
export const sourceLine = (
  x: Pick<EvidenceCard, 'source_label' | 'seen_at_label' | 'verification'>,
  runSource?: RunSource | string | null,
): string => x.source_label + ' · seen ' + x.seen_at_label + ' ET · ' + cardSuffix(x.verification, runSource);
