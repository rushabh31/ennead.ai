/**
 * The web app against the REAL backend (no mock server): desk-api serving the built app same-origin, the account worker
 * on the simulator gateway and the research worker on the fixture model provider, on a fresh seeded database.
 * Started by tests/ui-parity/stack.sh, which exports STACK_URL, STACK_DB, STACK_SETUP_TOKEN_FILE, STACK_RUN_DIR,
 * STACK_LIVE_FLAG and runs this config once with STACK_PHASE=off and once with STACK_PHASE=live:
 *   tests/ui-parity/stack.sh test [playwright args]
 *   STACK_PHASE=off tests/ui-parity/stack.sh test e2e/stack/20-paper-run.spec.ts
 * One shared backend and database: one worker, files in name order. Tests tagged @off-only / @live-only are filtered
 * out of the other phase. Without STACK_URL the global setup stops with a message (listing still works).
 */
import { defineConfig } from '@playwright/test';
import { AUTH_STATE, LIVE_ONLY, OFF_ONLY, PHASE, STACK_URL } from './e2e/stack/paths';

export default defineConfig({
  testDir: './e2e/stack',
  outputDir: './test-results/stack',
  globalSetup: './e2e/stack/global-setup.ts',
  workers: 1,
  fullyParallel: false,
  forbidOnly: true,
  retries: 0,
  timeout: 60_000,
  reporter: 'line',
  expect: { timeout: 10_000 },
  grepInvert: new RegExp(PHASE === 'live' ? OFF_ONLY : LIVE_ONLY),
  use: {
    baseURL: STACK_URL,
    storageState: AUTH_STATE,
    locale: 'en-US',
    timezoneId: 'America/New_York',
    viewport: { width: 1440, height: 900 },
    acceptDownloads: true,
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
  },
});
