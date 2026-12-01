/**
 * Environment of the stack suite, exported by tests/ui-parity/stack.sh (start_stack). Read by the config, the global
 * setup and the specs. Nothing here throws: `playwright test --list` must work without a running stack; the global
 * setup fails fast instead.
 */
import { resolve } from 'node:path';

export type Phase = 'off' | 'live';

/** desk-api, serving the built web app on the same origin */
export const STACK_URL = process.env.STACK_URL || undefined;
/** the stack's run directory (logs, tokens); removed with the stack */
export const RUN_DIR = process.env.STACK_RUN_DIR || undefined;
/** the signed-in session of the global setup; kept next to the stack's own secrets, never under test-results */
export const AUTH_STATE = RUN_DIR ? resolve(RUN_DIR, 'playwright-auth.json') : undefined;

/** "off" (DESK_LIVE_TRADING unset) or "live" (DESK_LIVE_TRADING=enabled); STACK_LIVE_FLAG is the fallback */
export const PHASE_RAW: string | undefined =
  process.env.STACK_PHASE ||
  (process.env.STACK_LIVE_FLAG === '1' ? 'live' : process.env.STACK_LIVE_FLAG === '0' ? 'off' : undefined);
export const PHASE: Phase = PHASE_RAW === 'live' ? 'live' : 'off';

/** tags: a test with one of these runs only in that phase (the config filters the other out with grepInvert) */
export const OFF_ONLY = '@off-only';
export const LIVE_ONLY = '@live-only';
