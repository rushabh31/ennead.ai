#!/usr/bin/env node
// Writes tests/ui-parity/DEVIATIONS.md from apps/desk-web/e2e/deviations.ts (the single source).
//   node tests/ui-parity/gen-deviations.mjs            rewrite the table
//   node tests/ui-parity/gen-deviations.mjs --check    exit 1 when DEVIATIONS.md is out of date
// Needs a Node that strips TypeScript types (22.18+ / 23.6+ / 25).
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const { renderDeviationsMarkdown } = await import(resolve(here, '../../apps/desk-web/e2e/deviations.ts'));
const target = resolve(here, 'DEVIATIONS.md');
const want = renderDeviationsMarkdown();
if (process.argv.includes('--check')) {
  if (readFileSync(target, 'utf8') !== want) {
    console.error('DEVIATIONS.md is out of date: run node tests/ui-parity/gen-deviations.mjs');
    process.exit(1);
  }
} else writeFileSync(target, want);
