/** Registry of the mock server's handlers: one file per area, so screen work never edits a shared file. */
import type { Handler, World } from '../world';
import { admin } from './admin';
import { agents } from './agents';
import { book } from './book';
import { calibrations } from './calibrations';
import { desk } from './desk';
import { discovery } from './discovery';
import { room } from './room';
import { shell } from './shell';
import { evidence } from './evidence';
import { rustDesign } from './rustDesign';

export const areas = { shell, desk, room, book, agents, admin, evidence, calibrations, discovery, rustDesign } as const;
export type Area = keyof typeof areas;

/** operation id -> handler, merged from every area; an operation handled twice is a bug. */
export function buildHandlers(w: World): Record<string, Handler> {
  const merged: Record<string, Handler> = {};
  const owner: Record<string, string> = {};
  for (const [name, make] of Object.entries(areas)) {
    for (const [op, h] of Object.entries(make(w))) {
      if (owner[op]) throw new Error(`mock operation ${op} handled by both ${owner[op]} and ${name}`);
      owner[op] = name;
      merged[op] = h;
    }
  }
  return merged;
}
