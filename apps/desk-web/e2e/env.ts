import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
export const WEB_DIR = resolve(here, '..');
export const ROOT = resolve(here, '../../..');
export const RESULTS = resolve(ROOT, 'tests/ui-parity/results');
export const REFERENCE_HTML = resolve(ROOT, 'docs/design/ennead-v10-reference.html');

/**
 * Which build is compared with the reference.
 *   app (default): the React app on a Vite dev server in its built-in mock mode (VITE_MOCK=1), 127.0.0.1:<ephemeral>
 *   ref          : the reference again, driven only through its UI. Proves the harness (reference vs itself).
 * PARITY_APP_URL points at an already running desk instead (e.g. a full stack from tests/ui-parity/stack.sh).
 */
export const SUBJECT: 'app' | 'ref' = process.env.PARITY_SUBJECT === 'ref' ? 'ref' : 'app';
export const EXTERNAL_APP_URL = process.env.PARITY_APP_URL;

/** Set by global-setup (ephemeral ports), read by tests in the worker processes. */
export const refUrl = () => must('PARITY_REF_URL');
export const appUrl = () => must('PARITY_APP_URL_RESOLVED');
export const urlOf = (target: Target) => (target === 'ref' ? refUrl() : appUrl());
function must(name: string): string {
  const v = process.env[name];
  if (!v) throw new Error(`${name} is not set: global-setup did not run`);
  return v;
}

export type Target = 'ref' | 'app';

export const ROUTES = [
  'desk', 'opportunities', 'room', 'orders', 'receipts', 'mandates', 'guard', 'models', 'studio',
  'strategies', 'lab', 'performance', 'providers', 'brokers', 'golive', 'settings', 'audit',
] as const;
export type Route = (typeof ROUTES)[number];
export const THEMES = ['light', 'dark'] as const;
export const ENVS = ['paper', 'live'] as const; // live = the locked book (never armed in the matrix)
export const WIDTHS = [1440, 1320, 1180, 1100, 760, 420, 390] as const;
/** the v8 phone cell (390 × 844); every other width uses a 900px-high viewport */
export const heightFor = (width: number): number => (width === 390 ? 844 : 900);
export type Theme = (typeof THEMES)[number];
export type Env = (typeof ENVS)[number];

export const FIXED_TIME = new Date('2026-11-20T15:10:00Z');
