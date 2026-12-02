/** Test helpers of the desk slice: the app on the Ennead mock server, and markup canonicalisation. */
import { act, render, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect } from 'vitest';
import { resetClient } from '../../api/client';
import { tapeRows } from '../../room/model';
import { createMock, installMock, type Mock } from '../../mocks';
import { resetUi } from '../../room/uiState';
import { closeDialog, DialogHost } from '../../shell/dialog';
import { StoreProvider, useStore } from '../../state/store';
import DeskScreen from '../../screens/desk';
import OpportunitiesScreen from '../../screens/opportunities';
import type { ComponentType } from 'react';
import { resetDeskUi } from '../../screens/desk/data';
import { resetBook, setEnv } from '../../theme/book';
import { setTheme } from '../../theme/theme';
import { ennead, toLiveBook, type EnneadState } from '../ennead-ref';

let uninstall: (() => void) | undefined;

/* ---------- stand-ins for what A2d's mock does not serve yet (delete each once the mock serves it) ---------- */

/** the reference's "Why the crew wants this trade" titles: used only to pick the seqs a server would send */
const WHY_TITLES = ['Release verified', 'Spread checked', 'Downside estimated', 'Strategy selected'];

/** TODO(A2d): the mock's snapshot has no `rationale_seqs`; pick the seqs the server would list (A §4.5). */
export const withRationale = (b: any) =>
  b.rationale_seqs ? b : { ...b, rationale_seqs: tapeRows(b).filter((r) => WHY_TITLES.includes(r.title)).map((r) => r.seq) };

beforeEach(() => {
  localStorage.clear();
  resetBook();
  setTheme('light');
});
afterEach(() => {
  act(() => closeDialog());
  uninstall?.();
  uninstall = undefined;
  resetBook();
  setTheme('light');
  document.body.className = '';
});

export const $ = <T extends Element = HTMLElement>(selector: string): T => {
  const el = document.querySelector<T>(selector);
  if (!el) throw new Error('missing ' + selector);
  return el;
};

export async function settled(mock: Mock): Promise<void> {
  await waitFor(async () => {
    await act(() => new Promise((done) => setTimeout(done, 5)));
    expect(mock.pending()).toBe(0);
    expect(document.querySelector('#main')?.textContent).not.toContain('Loading…');
  });
}

/** The app on the Ennead mock server. `prepare` drives the world before the first render. */
const SCREENS: Record<string, ComponentType> = { desk: DeskScreen, opportunities: OpportunitiesScreen };

/** Just the screen inside the store, `#main`, the dialog host and the toast: nothing of other slices. */
function Book({ route }: { route: string }) {
  const store = useStore();
  const Screen = SCREENS[route]!;
  return (
    <>
      <button
        type="button"
        data-testid="to-live"
        onClick={() => {
          setEnv('live');
          store.setMode('live');
        }}
      />
      <main id="main" tabIndex={-1}>
        <Screen key={store.mode} />
      </main>
    </>
  );
}

export function Harness({ route }: { route: string }) {
  return (
    <StoreProvider>
      <Book route={route} />
      <dialog id="dialog" aria-labelledby="dialogTitle">
        <div className="cardhead">
          <h2 id="dialogTitle" />
          <button type="button" data-do="close" aria-label="Close dialog" onClick={closeDialog} />
        </div>
        <div id="dialogBody" className="pad" />
      </dialog>
      <div id="toast" className="toast" role="status" hidden />
      <div id="announce" className="sr" aria-live="polite" />
      <DialogHost />
    </StoreProvider>
  );
}

export async function renderDesk(
  route: 'desk' | 'opportunities' = 'desk',
  prepare?: (mock: Mock) => void | Promise<void>,
  book: 'paper' | 'live' = 'paper',
) {
  uninstall?.();
  resetClient();
  resetUi();
  resetDeskUi();
  const mock = createMock({ engine: 'ennead' });
  mock.override('getRunSnapshot', withRationale);
  uninstall = installMock(mock);
  // after the install, so a prepare may also call the API (it runs before the first render)
  await prepare?.(mock);
  resetClient();
  history.replaceState(null, '', '/#' + route);
  const view = render(<Harness route={route} />);
  await settled(mock);
  if (book === 'live') {
    await act(async () => void $('[data-testid=to-live]').click());
    await settled(mock);
  }
  return { mock, view };
}

/* ---------- reference states ---------- */

export type BriefingState = 'pending' | 'partial' | 'active' | 'closed' | 'quiet';
export type DeskState = BriefingState | 'paused' | 'staged1' | 'staged2';

const pauseFirst = (m: Mock) => void (m.world!.mandates.find((x) => x.env === 'paper')!.paused = true);
const stage = (n: number) => (m: Mock) =>
  m.world!.profiles.slice(0, n).forEach((p: any) => (p.draft = { ...p.published, model: p.published.model + '-next' }));

/** The mock server's world driven to a desk state. */
export const driveWorld: Record<DeskState, (mock: Mock) => void> = {
  pending: () => undefined,
  partial: (m) => {
    m.approveSeed();
    m.advance(12);
  },
  active: (m) => {
    m.approveSeed();
    m.advance(13);
  },
  closed: (m) => m.finishRun('Closed'),
  quiet: (m) => m.finishRun('Declined'),
  // the pending decision and a paused mandate: two items, so the nav shows
  paused: pauseFirst,
  staged1: (m) => {
    m.finishRun('Declined');
    stage(1)(m);
  },
  staged2: (m) => {
    m.finishRun('Declined');
    stage(2)(m);
  },
};

/** The reference mock in the same state. */
export const referenceState = (state: DeskState, extra?: (s: EnneadState) => void) =>
  (s: EnneadState) => {
    const run = s.runs[0];
    if (state === 'partial') Object.assign(run, { status: 'Partial fill', answer: 'approve' });
    if (state === 'active') Object.assign(run, { status: 'Open', answer: 'approve' });
    if (state === 'closed') Object.assign(run, { status: 'Closed', answer: 'approve' });
    if (state === 'quiet' || state === 'staged1' || state === 'staged2') Object.assign(run, { status: 'Declined', answer: 'decline' });
    if (state === 'paused') s.mandates[0].paused = true;
    if (state === 'staged1') s.drafts = { 0: { ...s.profiles[0] } };
    if (state === 'staged2') s.drafts = { 0: { ...s.profiles[0] }, 1: { ...s.profiles[1] } };
    extra?.(s);
  };

/**
 * Markup without the call card (C tests it): the same node is removed on both sides. The mandate id of "Resume
 * entries" is the server's UUID where the mock says "m1", so that `data-arg` is blanked on both sides too.
 */
export function stripCallCard(html: string): string {
  const box = document.createElement('div');
  box.innerHTML = html;
  box.querySelectorAll('section.callcard').forEach((e) => e.remove());
  box.querySelectorAll('[data-do="pause"][data-arg],[data-do="mandate"][data-arg],[data-do="authToggle"][data-arg]').forEach((e) => e.setAttribute('data-arg', '{mandate_id}'));
  // deviation desk-autopanel-live-pill: the mock's pill follows its local replay timer, the app's the server's run clock
  box.querySelectorAll('.card.clear .pill.mint').forEach((e) => (e.innerHTML = '{live pill}'));
  return box.innerHTML;
}

export { ennead, toLiveBook };

/* ---------- canonical markup ---------- */

const canonNode = (n: Node): string => {
  if (n.nodeType === 3) return (n.textContent ?? '').replace(/\s+/g, ' ');
  if (n.nodeType !== 1) return '';
  const el = n as Element;
  const attrs = [...el.attributes]
    .map((a) => {
      let v = a.value;
      if (a.name === 'style') {
        const probe = document.createElement('div');
        probe.style.cssText = v; // both sides go through the same CSS normaliser
        v = probe.style.cssText;
      }
      if (a.name === 'style')
        v = v
          .split(';')
          .map((d) => d.trim())
          .filter(Boolean)
          .map((d) => d.replace(/\s*:\s*/, ':').replace(/\s+/g, ' '))
          .sort()
          .join(';');
      return a.name + '="' + v.trim() + '"';
    })
    .sort()
    .join(' ');
  return '<' + el.tagName.toLowerCase() + (attrs ? ' ' + attrs : '') + '>' + [...el.childNodes].map(canonNode).join('') + '</' + el.tagName.toLowerCase() + '>';
};

/** Markup as a normalised string: sorted attributes, sorted style declarations, collapsed whitespace. */
export function canon(html: string): string {
  const box = document.createElement('div');
  box.innerHTML = html;
  return [...box.childNodes].map(canonNode).join('').replace(/> </g, '><');
}

/** The screen's markup: the children of `#main` minus the locked banner the shell may add. */
export const mainHtml = (): string => {
  const main = $('#main').cloneNode(true) as HTMLElement;
  main.querySelectorAll('.banner,.lockedbanner,[data-banner]').forEach((e) => e.remove());
  return main.innerHTML;
};

/** Split canonical markup at tag boundaries, for a readable first-difference message. */
export function firstDiff(a: string, b: string): string {
  const x = a.split(/(?=<)/);
  const y = b.split(/(?=<)/);
  for (let i = 0; i < Math.max(x.length, y.length); i++)
    if (x[i] !== y[i]) return `at piece ${i}\napp:  ${x.slice(Math.max(0, i - 2), i + 3).join('')}\nref:  ${y.slice(Math.max(0, i - 2), i + 3).join('')}`;
  return '';
}

/**
 * Differences the data contract forces, applied to the reference markup (listed in the slice report):
 * the daily-loss reset time is not served (`AccountSummary.daily_loss` has no label), so the app omits it.
 */
export const deviations = (refHtml: string): string => {
  const box = document.createElement('div');
  box.innerHTML = refHtml;
  // the locked-book banner belongs to the shell, not to the screen
  box.querySelectorAll('.attn-item').forEach((e) => /Live trading is locked/.test(e.textContent ?? '') && e.remove());
  return (
    box.innerHTML
      // the reference's answer events carry a stray detail "q" and a double period; the server's titles carry no period
      .replace(/\.\.<\/b> q</g, '.</b><')
      // deviation strategy-version-label (rulings §13): the default fixture runs the Target 2 strategy @5
      .replace(/Event continuation v3/g, 'Event continuation v5')
  );
};

/**
 * Canonical equality that tolerates pixel noise: the reference draws the chart from floats, the server sends
 * 2 dp cents, so path and axis coordinates may differ by a hundredth. Everything else must match exactly.
 */
export function sameMarkup(app: string, ref: string, tolerance = 0.06): void {
  // the reset label is shown when the server sends one (it may not): compared without it
  const noReset = (h: string) => h.replace(' · resets 16:00 ET', '');
  const a = canon(noReset(app));
  const b = canon(noReset(deviations(ref)));
  if (a === b) return;
  const split = (x: string) => x.split(/(-?\d+\.\d+)/);
  const x = split(a);
  const y = split(b);
  const ok =
    x.length === y.length &&
    x.every((part, i) => (i % 2 ? Math.abs(Number(part) - Number(y[i])) <= tolerance : part === y[i]));
  if (ok) return;
  const at = x.findIndex((part, i) => (i % 2 ? Math.abs(Number(part) - Number(y[i])) > tolerance : part !== y[i]));
  throw new Error('first mismatch at token ' + at + '\napp: ' + x.slice(Math.max(0, at - 3), at + 3).join('') + '\nref: ' + y.slice(Math.max(0, at - 3), at + 3).join(''));
}
