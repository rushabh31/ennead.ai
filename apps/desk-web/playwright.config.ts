/**
 * Ennead UI parity (reference: docs/design/ennead-v10-reference.html, served unmodified).
 *
 *   pnpm exec playwright test --project=normalizer                 pure helpers
 *   pnpm exec playwright test --project=structure                  reference vs app, 17 routes x 2 themes x 2 envs x 6 widths
 *   pnpm exec playwright test --project=flows-ref                  behaviour specs against the reference (validates selectors)
 *   pnpm exec playwright test --project=flows-app                  the same specs against the app
 *   pnpm exec playwright test --project=a11y-ref --project=a11y-app
 *   PARITY_SUBJECT=ref pnpm exec playwright test --project=structure   harness self-check: reference vs itself
 *
 * `--grep` friendly names: `[route][theme][env][width]`, e.g. --grep '\[room\]\[dark\]\[live\]'.
 * Servers (127.0.0.1, ephemeral ports) are started by e2e/global-setup.ts. The app runs on Vite in its mock mode
 * (VITE_MOCK=1), so no database, Rust build or worker is needed. Results land in tests/ui-parity/results.
 */
import { defineConfig } from '@playwright/test';

const reporters: Parameters<typeof defineConfig>[0]['reporter'] = [
  ['list'],
  ['json', { outputFile: '../../tests/ui-parity/results/report.json' }],
];

export default defineConfig({
  testDir: './e2e',
  outputDir: '../../tests/ui-parity/results/output',
  globalSetup: './e2e/global-setup.ts',
  workers: Number(process.env.PARITY_WORKERS ?? 4),
  fullyParallel: true,
  forbidOnly: true,
  retries: 0,
  timeout: 60_000,
  reporter: reporters,
  expect: { timeout: 8_000 },
  use: { locale: 'en-US', timezoneId: 'America/New_York', viewport: { width: 1440, height: 900 } },
  projects: [
    { name: 'normalizer', testMatch: /10-normalizer\.spec\.ts/ },
    { name: 'structure', testMatch: /20-structure\.spec\.ts/ },
    { name: 'flows-ref', testMatch: /30-flows\.spec\.ts/, use: { target: 'ref' } },
    { name: 'flows-app', testMatch: /30-flows\.spec\.ts/, use: { target: 'app' }, timeout: 25_000, expect: { timeout: 4_000 } },
    // B's desk layout spec and C's plan and room specs drive the reference and the app themselves (no `target`)
    { name: 'desk-layout', testMatch: /31-desk\.spec\.ts/ },
    { name: 'plan', testMatch: /32-plan\.spec\.ts/ },
    { name: 'room', testMatch: /33-room\.spec\.ts/ },
    { name: 'features', testMatch: /34-features\.spec\.ts/, timeout: 25_000, expect: { timeout: 4_000 } },
    { name: 'a11y-ref', testMatch: /40-a11y\.spec\.ts/, use: { target: 'ref' } },
    { name: 'a11y-app', testMatch: /40-a11y\.spec\.ts/, use: { target: 'app' }, timeout: 25_000, expect: { timeout: 4_000 } },
  ],
});
