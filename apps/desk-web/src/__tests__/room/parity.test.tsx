// @vitest-environment jsdom
import { describe, expect, test } from 'vitest';
import { api } from '../../api/client';
import type { Mock } from '../../mocks';
import { ennead, toLiveBook, type EnneadState } from '../ennead-ref';
import { $, firstDiff, normalize, renderRoom } from './helpers';
import { APP_ONLY, BOTH, REF_ONLY } from './shared';

type Env = 'paper' | 'live';
interface State {
  name: string;
  env?: Env;
  theme?: 'light' | 'dark';
  /** the reference run */
  ref: (run: Record<string, any>) => void;
  /** drive the mock server to the same state */
  app: (mock: Mock) => void | Promise<void>;
  /** known differences of the mock server's data from the reference's hard-coded story */
  fix?: [RegExp, string][];
  /** differences on the reference side */
  refFix?: [RegExp, string][];
  /** drive the reference after it loads (v10 streams an unfinished automatic run on its own) */
  refAfter?: (ref: { act(action: string, arg?: string): Promise<void> }) => Promise<void>;
}

const BAR_STATUS = (bar: number) => (bar >= 23 ? 'Closed' : bar >= 20 ? 'Exiting' : bar >= 13 ? 'Open' : bar === 12 ? 'Partial fill' : 'Accepted');
const approved = (bar: number): State => ({
  name: `approved, bar ${bar} (${BAR_STATUS(bar)})`,
  ref: (r) => Object.assign(r, { answer: 'approve', status: BAR_STATUS(bar), bar }),
  app: (m) => {
    m.approveSeed();
    m.advance(bar);
  },
});

/** a fresh run (R-1043) instead of the seeded one, so the Room has a single run in both worlds */
function freshRun(m: Mock, fixture: string, auto = false) {
  const w = m.world!;
  const seed = w.find(m.seedRunId);
  const mandate = w.mandate(seed.mandateId);
  if (auto) mandate.authority = 'auto_paper';
  const run = w.newRun(mandate, fixture);
  w.runs.splice(w.runs.indexOf(seed), 1);
  return run;
}

const states: State[] = [
  {
    name: 'abstained at the entry gate',
    ref: (r) => Object.assign(r, { id: 'R-1043', status: 'Abstained', bar: 6, reason: 'Spread of 24 bp exceeds the 15 bp ceiling.' }),
    app: (m) => void freshRun(m, 'wide-spread-session'),
    // no proposal exists: the server names no strategy version and no expected model cost (the spend bar has no ceiling)
    refFix: [
      [/R-1043 · Event continuation v3 · /g, 'R-1043 · '],
      [/(background:var\(--accent\);width:)[\d.]+%/g, '$10%'],
    ],
  },
  {
    name: 'automatic execution, position open',
    ref: (r) => Object.assign(r, { id: 'R-1043', status: 'Open', bar: 15, auto: true }),
    app: (m) => m.world!.advance(freshRun(m, 'earnings-session-t2', true), 15),
    // v10 starts the replay timer at load for an automatic run that is not finished: the reference is paused like the app
    refAfter: async (ref) => ref.act('tplay'),
  },
  { name: 'awaiting your call', ref: () => {}, app: () => {} },
  { name: 'awaiting your call, dark', theme: 'dark', ref: () => {}, app: () => {} },
  approved(11),
  { ...approved(12), fix: [[/\+\$16\.50/g, '+$16.05'], [/\+\$18\.75/g, '+$18.00']] },
  approved(15),
  approved(19),
  approved(20),
  approved(22),
  approved(23),
  { name: 'declined', ref: (r) => Object.assign(r, { answer: 'decline', status: 'Declined', bar: 10 }), app: (m) => m.finishRun('Declined') },
  {
    name: 'awaiting your call, live book',
    env: 'live',
    ref: () => {},
    app: () => {},
    // deviation room-live-gate-notice (e2e/deviations.ts): the notice names the first missing live-access step
    fix: [[/Live trading is locked: [^<]*\./g, 'Live trading is locked. Finish live access setup first.']],
  },
  {
    name: 'flattened at bar 15',
    ref: (r) => Object.assign(r, { answer: 'approve', status: 'Closed', bar: 15, flat: { bar: 15, qty: 40, price: 50.13, cancel: 0 } }),
    app: async (m) => {
      m.approveSeed();
      m.advance(14);
      await api.executeFlatten({ accountId: m.world!.runsOf('paper')[0]!.events[0].account_id }, { plan_digest: 'x'.repeat(64), reason: 'test' });
    },
  },
];

describe('room parity with the reference', () => {
  for (const s of states) {
    test(s.name, async () => {
      const env = s.env ?? 'paper';
      const { mock } = await renderRoom({
        env,
        theme: s.theme,
        prepare: async (m) => {
          // the reference opens paused: the clock does not run on its own
          await s.app(m);
          m.world!.runs.forEach((r) => (r.paused = true));
        },
      });
      const ref = await ennead({
        route: 'room',
        patch: (state: EnneadState) => {
          if (s.theme) state.theme = s.theme;
          if (env === 'live') toLiveBook(state);
          s.ref(state.runs[0]);
        },
      });
      await s.refAfter?.(ref);
      const app = normalize($('#main').innerHTML, [...BOTH, ...APP_ONLY, ...(s.fix ?? [])]);
      const want = normalize(ref.main(), [...BOTH, ...REF_ONLY, ...(s.refFix ?? [])]);
      ref.close();
      void mock;
      expect(firstDiff(app, want)).toBe('');
    });
  }
});
