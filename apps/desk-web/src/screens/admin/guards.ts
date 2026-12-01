import type { GuardKey } from '../../api/types';

/** The five automatic guards (reference `GUARDS`, line 1072): mock key, server key, title, effect. */
export const GUARDS: readonly [string, GuardKey, string, string][] = [
  ['dayloss', 'daily_loss', 'Daily loss ceiling reached', 'Pauses new entries until the 16:00 ET reset.'],
  ['stale', 'stale_data', 'Market data older than 5 seconds', 'Holds every new order. Existing stops stay at the broker.'],
  ['timeout', 'agent_timeout', 'A required agent times out', 'The run abstains. No order is sent on partial evidence.'],
  ['uncovered', 'uncovered', 'Shares held without a confirmed stop', 'Alerts you at once and blocks new entries.'],
  ['expiry', 'authority_expiry', 'Live authority expires', 'Agents drop back to research only in the live book.'],
];

export const ACTIVE = ['Accepted', 'Partial fill', 'Open', 'Exiting'];
