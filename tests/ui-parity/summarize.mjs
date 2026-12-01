#!/usr/bin/env node
// Summarises results/report.json (written by the last playwright run): pass/fail counts and,
// for the structure project, failures by route and by check (dom / boxes / pixels).
//   node tests/ui-parity/summarize.mjs [path/to/report.json]
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const report = JSON.parse(readFileSync(process.argv[2] ?? resolve(here, 'results/report.json'), 'utf8'));
const rows = [];
const walk = (suite) => {
  for (const spec of suite.specs ?? [])
    for (const t of spec.tests ?? []) {
      const r = t.results?.at(-1);
      rows.push({ project: t.projectName, title: spec.title, ok: t.status === 'expected' || t.status === 'skipped', annotations: t.annotations ?? [], error: r?.error?.message?.split('\n')[0] ?? '' });
    }
  for (const s of suite.suites ?? []) walk(s);
};
report.suites.forEach(walk);
const by = (key, list) => list.reduce((m, r) => ((m[key(r)] ??= []).push(r), m), {});
for (const [project, list] of Object.entries(by((r) => r.project, rows))) {
  const failed = list.filter((r) => !r.ok);
  console.log(`\n${project}: ${list.length - failed.length} passed, ${failed.length} failed of ${list.length}`);
  if (project === 'structure' || project === 'a11y-app' || project === 'a11y-ref') {
    const routes = by((r) => /^\[(\w+)\]/.exec(r.title)?.[1] ?? '-', list);
    for (const [route, rs] of Object.entries(routes)) {
      const bad = rs.filter((r) => !r.ok);
      if (!bad.length) continue;
      const checks = ['dom', 'boxes', 'pixels'].map((c) => `${c} ${bad.filter((r) => r.annotations.some((a) => a.type === c)).length}`);
      console.log(`  ${route.padEnd(14)} ${bad.length}/${rs.length} cells fail  (${checks.join(', ')})`);
    }
  } else for (const r of failed) console.log(`  FAIL ${r.title}  ${r.error}`);
}
