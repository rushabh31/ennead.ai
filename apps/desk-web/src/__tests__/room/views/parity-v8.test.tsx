/**
 * Story, Crew and Evidence views against the Ennead_8 reference (shared loader `ennead-ref.ts`, `normalize`/`firstDiff`
 * and `shared.ts` replacements). View-specific normalisation:
 * - `data-sid`: a sequence number on the server, bar*100+i in the reference;
 * - the contents of `svg.clinks` and `#cchips` and the svg's size attributes (jsdom has no layout: every rect is 0);
 * - Evidence: the reference's " of 27" (deviation `room-evidence-total`).
 *
 * jsdom applies no stylesheet, so the 390×844 phone cases check that the markup does not depend on the viewport (both
 * sides are rendered at that width); the phone layout itself (stacked Crew columns, hidden connectors) is CSS only.
 */
import { act } from '@testing-library/react';
import { afterEach, describe, expect, test } from 'vitest';
import { api } from '../../../api/client';
import type { Mock } from '../../../mocks';
import { ennead, toLiveBook, type EnneadPage, type EnneadState } from '../../ennead-ref';
import { $, click, firstDiff, normalize, renderRoom, tick } from '../helpers';
import { APP_ONLY, BOTH, REF_ONLY } from '../shared';

type Env = 'paper' | 'live';
interface State {
  name: string;
  env?: Env;
  ref: (run: Record<string, any>) => void;
  app: (mock: Mock) => void | Promise<void>;
  fix?: [RegExp, string][];
  refFix?: [RegExp, string][];
}

const BAR_STATUS = (bar: number) => (bar >= 23 ? 'Closed' : bar >= 20 ? 'Exiting' : bar >= 13 ? 'Open' : bar === 12 ? 'Partial fill' : 'Accepted');
const approved = (bar: number): State => ({
  name: `approved, bar ${bar}`,
  ref: (r) => Object.assign(r, { answer: 'approve', status: BAR_STATUS(bar), bar }),
  app: (m) => {
    m.approveSeed();
    m.advance(bar);
  },
});

function freshRun(m: Mock, fixture: string) {
  const w = m.world!;
  const seed = w.find(m.seedRunId);
  const run = w.newRun(w.mandate(seed.mandateId), fixture);
  w.runs.splice(w.runs.indexOf(seed), 1);
  return run;
}

const STATES: State[] = [
  { name: 'pending (bar 10)', ref: () => {}, app: () => {} },
  approved(12),
  approved(20),
  approved(23),
  { name: 'declined', ref: (r) => Object.assign(r, { answer: 'decline', status: 'Declined', bar: 10 }), app: (m) => m.finishRun('Declined') },
  {
    name: 'abstained (wide-spread fixture)',
    ref: (r) => Object.assign(r, { id: 'R-1043', status: 'Abstained', bar: 6, reason: 'Spread of 24 bp exceeds the 15 bp ceiling.' }),
    app: (m) => void freshRun(m, 'wide-spread-session'),
    refFix: [
      [/R-1043 · Event continuation v3 · /g, 'R-1043 · '],
      [/(background:var\(--accent\);width:)[\d.]+%/g, '$10%'],
    ],
  },
  {
    name: 'flattened',
    ref: (r) => Object.assign(r, { answer: 'approve', status: 'Closed', bar: 15, flat: { bar: 15, qty: 40, price: 50.13, cancel: 0 } }),
    // mock copy (A2d, src/mocks): the "You flattened" row details the share count; the reference says "Sell everything"
    fix: [[/<h4>You flattened<\/h4><p>Sell 40 shares at market\.<\/p>/g, '<h4>You flattened</h4><p>Sell everything at market.</p>']],
    app: async (m) => {
      m.approveSeed();
      m.advance(14);
      await api.executeFlatten({ accountId: m.world!.runsOf('paper')[0]!.events[0].account_id }, { plan_digest: 'x'.repeat(64), reason: 'test' });
    },
  },
  {
    name: 'live book',
    env: 'live',
    ref: () => {},
    app: () => {},
    fix: [[/Live trading is locked: [^<]*\./g, 'Live trading is locked. Finish live access setup first.']],
  },
];

interface View {
  name: string;
  steps: [action: string, arg?: string][];
}
const VIEWS: View[] = [
  { name: 'story (default step)', steps: [['roomView', 'story']] },
  { name: 'story (3rd step)', steps: [['roomView', 'story'], ['storyStep', '#3']] },
  { name: 'team (none selected)', steps: [['roomView', 'team']] },
  { name: 'team (teamNode 5)', steps: [['roomView', 'team'], ['teamNode', '5']] },
  { name: 'team (teamNode -1)', steps: [['roomView', 'team'], ['teamNode', '-1']] },
  { name: 'evidence', steps: [['roomView', 'evidence']] },
];

const VIEW_ONLY: [RegExp, string][] = [
  [/ data-sid="[\d.]+"/g, ''],
  // the reference's storySet uses classList.remove('on'), which drops the trailing space of the old step's class
  [/class="sstep ?"/g, 'class="sstep"'],
  [/<svg aria-hidden="true" class="clinks"[^>]*>[\s\S]*?<\/svg>/g, '<svg aria-hidden="true" class="clinks"></svg>'],
  [/<div aria-hidden="true" id="cchips">[\s\S]*?<\/div>/g, '<div aria-hidden="true" id="cchips"></div>'],
  // deviation room-evidence-total
  [/(<span class="eyebrow">Recorded so far<\/span><b>\d+) of \d+<\/b>/g, '$1</b>'],
];

/** the nth element with this data-do (1-based, "#n"), else the one with this data-arg */
const pick = (root: ParentNode, action: string, arg?: string) => {
  const all = [...root.querySelectorAll<HTMLElement>(`[data-do="${action}"]`)];
  const el = arg?.startsWith('#') ? all[Number(arg.slice(1)) - 1] : all.find((x) => arg === undefined || x.getAttribute('data-arg') === arg);
  if (!el) throw new Error(`no [data-do="${action}"] ${arg ?? ''}`);
  return el;
};

let ref: EnneadPage | undefined;
afterEach(() => {
  ref?.close();
  ref = undefined;
});

async function compare(s: State, v: View, width: number) {
  const env = s.env ?? 'paper';
  Object.defineProperty(window, 'innerWidth', { configurable: true, value: width });
  await renderRoom({
    env,
    prepare: async (m) => {
      await s.app(m);
      m.world!.runs.forEach((r) => (r.paused = true));
    },
  });
  ref = await ennead({
    route: 'room',
    patch: (state: EnneadState) => {
      if (env === 'live') toLiveBook(state);
      s.ref(state.runs[0]);
    },
  });
  Object.defineProperty(ref.dom.window, 'innerWidth', { configurable: true, value: width });
  for (const [action, arg] of v.steps) {
    await click(pick(document, action, arg));
    await tick(20);
    pick(ref.document, action, arg).click();
    await new Promise((done) => setTimeout(done, 0));
  }
  await act(() => new Promise((done) => setTimeout(done, 20)));
  const app = normalize($('#main').innerHTML, [...BOTH, ...APP_ONLY, ...VIEW_ONLY, ...(s.fix ?? [])]);
  const want = normalize(ref.main(), [...BOTH, ...REF_ONLY, ...VIEW_ONLY, ...(s.refFix ?? [])]);
  return { diff: firstDiff(app, want), app };
}

/** the case really shows the view's server data (not two empty states compared) */
const MARKER: Record<string, RegExp> = {
  story: /class="sstep/,
  team: /class="csay">(?!Not involved yet)/,
  evidence: /<article class="ev">/,
};

for (const [label, width] of [
  ['1440', 1440],
  ['390x844 phone', 390],
] as const)
  describe(`Room views parity v8 at ${label}`, () => {
    for (const s of STATES)
      for (const v of VIEWS)
        test(`${v.name} · ${s.name}`, async () => {
          const { diff, app } = await compare(s, v, width);
          expect(diff).toBe('');
          expect(app).toMatch(MARKER[v.steps[0]![1]!]!);
          if (v.name === 'team (teamNode 5)' && !s.name.startsWith('abstained')) expect(app).toMatch(/aria-label="Challenger"[\s\S]*Reasoning, in its own words<\/div><div class="thought">/);
        }, 30_000);
  });
