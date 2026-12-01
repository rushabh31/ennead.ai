/**
 * Functional end-to-end tests: every reachable feature of the app on its mock dev server (VITE_MOCK=1).
 *   pnpm exec playwright test -c playwright.functional.config.ts e2e/functional/<area> --reporter=line
 * Reuses e2e/global-setup.ts (starts the app's Vite dev server on an ephemeral 127.0.0.1 port).
 */
import { defineConfig } from '@playwright/test';

export default defineConfig({
  testDir: './e2e/functional',
  outputDir: './test-results/functional',
  globalSetup: './e2e/global-setup.ts',
  workers: 2,
  fullyParallel: true,
  forbidOnly: true,
  retries: 0,
  timeout: 30_000,
  reporter: 'line',
  expect: { timeout: 6_000 },
  use: { locale: 'en-US', timezoneId: 'America/New_York', viewport: { width: 1440, height: 900 }, acceptDownloads: true },
});
