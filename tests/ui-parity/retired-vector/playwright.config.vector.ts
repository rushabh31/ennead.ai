/**
 * UI parity (task U): the `prototype` project writes the baselines from the Vector HTML, the `app`
 * project compares the running desk with them.
 *
 *   pnpm exec playwright test --project=prototype --update-snapshots
 *   pnpm exec playwright test --project=app
 *
 * Without DESK_E2E_BASE_URL the app project starts a throwaway local stack (tests/ui-parity/stack.sh).
 * With it, an already running fresh stack is used and DESK_E2E_SETUP_TOKEN_FILE / DESK_E2E_DATABASE
 * name its setup token and database.
 */
import { defineConfig } from '@playwright/test';
import { APP_URL, AUTH_STATE, EXTERNAL, PROTOTYPE_URL } from './e2e/env';

const projects = process.argv.filter((a) => a.startsWith('--project='));
const wantsApp = !projects.length || projects.some((a) => a !== '--project=prototype');

export default defineConfig({
  testDir: './e2e',
  outputDir: '../../tests/ui-parity/results/output',
  snapshotPathTemplate: '../../tests/ui-parity/baselines/{arg}{ext}',
  workers: 1,
  fullyParallel: false,
  forbidOnly: true,
  retries: 0,
  // a missing baseline fails; only the prototype command (--update-snapshots) writes them
  updateSnapshots: 'none',
  timeout: 120_000,
  reporter: [['list']],
  expect: { toHaveScreenshot: { maxDiffPixelRatio: 0.002, animations: 'disabled' } },
  use: { locale: 'en-US', timezoneId: 'America/New_York', viewport: { width: 1440, height: 900 } },
  webServer:
    wantsApp && !EXTERNAL
      ? {
          command: '../../tests/ui-parity/stack.sh',
          url: APP_URL + '/v1/health',
          reuseExistingServer: false,
          timeout: 60_000,
          gracefulShutdown: { signal: 'SIGTERM', timeout: 15_000 },
        }
      : undefined,
  projects: [
    { name: 'prototype', testMatch: /(screens|flow)\.spec\.ts/, use: { baseURL: PROTOTYPE_URL } },
    { name: 'app-setup', testMatch: /auth\.setup\.ts/, use: { baseURL: APP_URL } },
    {
      name: 'app',
      testMatch: /\.spec\.ts/,
      dependencies: ['app-setup'],
      use: { baseURL: APP_URL, storageState: AUTH_STATE },
    },
  ],
});
