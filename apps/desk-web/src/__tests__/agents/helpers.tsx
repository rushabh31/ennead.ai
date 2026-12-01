/** Shared by the agents slice tests: the app against the Ennead mock server, and the reference page to compare with. */
import { act, fireEvent } from '@testing-library/react';
import { createMock } from '../../mocks';
import { setTheme } from '../../theme/theme';
import { resetBook, setEnv } from '../../theme/book';
import type { RouteKey } from '../../routes';
import { resetCapabilities } from '../../screens/agents/rules';
import { ennead, toLiveBook, type EnneadState } from '../ennead-ref';
import { $, renderApp, settled } from '../helpers/app';
import { REF_PAGE_TEXT } from '../../../e2e/normalize';

export { $, settled, ennead, toLiveBook, act, fireEvent };

export interface Variant {
  theme?: 'light' | 'dark';
  env?: 'paper' | 'live';
}

/** Provider uuids of the mock server (uuid(7000 + i)) read as the reference's `p<i>`. */
const PROVIDER_ID = /00000000-0000-4000-8000-0000000070(\d\d)/g;

/** Same markup, ignoring attribute order, style spacing and the ids that differ by construction. */
export function norm(html: string): string {
  const t = document.createElement('template');
  t.innerHTML = html.replace(PROVIDER_ID, (_, n: string) => 'p' + Number(n));
  const walk = (n: Element) => {
    const attrs = [...n.attributes].map((a) => [a.name, a.value] as const).sort(([a], [b]) => a.localeCompare(b));
    for (const [k] of attrs) n.removeAttribute(k);
    for (const [k, v] of attrs) {
      if (k === 'style') {
        const probe = document.createElement('div');
        probe.setAttribute('style', v);
        n.setAttribute(k, probe.style.cssText);
      } else n.setAttribute(k, v);
    }
    [...n.children].forEach(walk);
  };
  [...t.content.children].forEach(walk);
  return t.innerHTML;
}

export async function mountRoute(route: RouteKey, variant: Variant = {}, prepare?: (mock: ReturnType<typeof createMock>) => void) {
  resetBook();
  setTheme(variant.theme ?? 'light');
  resetCapabilities();
  const mock = createMock({ engine: 'ennead' });
  prepare?.(mock);
  if (variant.env === 'live') setEnv('live');
  const view = await renderApp(route, mock);
  return { ...view, mock };
}

/** The reference's `#main` for a route and variant, patched with `patch`. */
export async function reference(route: string, variant: Variant = {}, patch?: (s: EnneadState) => void) {
  const page = await ennead({
    route,
    patch: (s) => {
      if (variant.theme) s.theme = variant.theme;
      if (variant.env === 'live') toLiveBook(s);
      patch?.(s);
    },
  });
  return page;
}

export const mainHtml = () => $('#main').innerHTML;

export async function click(el: Element) {
  await act(async () => void fireEvent.click(el));
}
export async function change(el: Element, value: string) {
  await act(async () => void fireEvent.change(el, { target: { value } }));
}

/** Reference copy that is false under real routing, with the app's replacement (reported as deviations). */
/** Seed text of the mock server (contracts/examples) that is worded differently from the reference's fixtures: data, not UI. */
export const SEED_WORDING: readonly (readonly [string, string])[] = [
  ['an executable spread cleared', 'executable spread cleared'],
  ['a failed stress test', 'failed stress test'],
];

export const COPY_DEVIATIONS: readonly (readonly [string, string])[] = [
  [
    'Prototype connections are local configuration records. Use a vault reference or a temporary demo key. Connection checks validate the fixture configuration offline.',
    'Connections are stored by the local desk. Use a vault reference or a temporary session key held in server memory. Connection checks validate the fixture configuration offline.',
  ],
  [
    'Held in memory until reload. Enter a test value only.',
    'Held in server memory until restart. Enter a test value only.',
  ],
  [
    'Save a local setup draft. Broker authentication and external execution require the backend gateway.',
    'Save a setup draft. Broker credentials are read by the account worker only. Live routing stays locked until live access is unlocked.',
  ],
  [
    'Executes the seeded KITE scenario in your browser. Partial fills, duplicate-fill suppression and trade economics come from a fixed replay.',
    'Executes the seeded KITE scenario on the desk paper simulator. Partial fills, duplicate-fill suppression and trade economics come from a fixed replay.',
  ],
];

/**
 * The reference-side deviations the parity run applies too, so vitest and Playwright cannot drift:
 *  - `strategy-version-label` (rulings §13): the reference's "Event continuation v3" / "Version 3 · research fixture"
 *    read as the app's @5. The text rules are imported from e2e/normalize.ts (`REF_PAGE_TEXT`), the one definition.
 *  - `strategy-score-unscored`: where the APP shows "Observed score —", the reference's score at the same position is
 *    "—"; and on an unscored version, where the app's `p.muted` run note is empty, the reference's note is blanked and,
 *    when the app has no Instrument row, the reference's Instrument row is dropped (both come from the scored run).
 *    This mirrors e2e/normalize.ts `maskUnscoredScores` / `maskUnscoredNotes` on DOM markup instead of RawNode trees.
 * Nothing else is masked.
 */
const VERSION_RULES = REF_PAGE_TEXT.filter((r) => r.id === 'strategy-version-label');

const squash = (s: string | null | undefined) => (s ?? '').replace(/\s+/g, ' ').trim();

function scoreCells(root: ParentNode): Element[] {
  return [...root.querySelectorAll('.row')]
    .filter((r) => r.children.length === 2 && squash(r.children[0]!.textContent) === 'Observed score')
    .map((r) => r.children[1]!);
}

export interface ParityOptions {
  /** the version on view has no scored run (its Observed score is "—" in the app), for markup without a score row */
  unscored?: boolean;
}

/** Applies the deviations above to the reference markup, given the app's markup. */
export function applyParityDeviations(actual: string, expected: string, opts: ParityOptions = {}): string {
  let html = VERSION_RULES.reduce((h, r) => h.replace(new RegExp(r.re, 'g'), r.to), expected);
  const ref = document.createElement('template');
  ref.innerHTML = html;
  const app = document.createElement('template');
  app.innerHTML = actual;
  const appScores = scoreCells(app.content);
  let unscored = !!opts.unscored;
  scoreCells(ref.content).forEach((cell, i) => {
    if (appScores[i] && squash(appScores[i]!.textContent) === '—' && squash(cell.textContent) !== '—') {
      cell.innerHTML = '—';
      unscored = true;
    }
  });
  if (unscored) {
    const appNotes = [...app.content.querySelectorAll('p.muted')];
    [...ref.content.querySelectorAll('p.muted')].forEach((p, i) => {
      if (appNotes[i] && squash(appNotes[i]!.textContent) === '') p.innerHTML = '';
    });
    // the instrument also comes from the latest scored run: absent in the app, so dropped from the reference
    const label = (r: Element) => (r.children.length === 2 ? squash(r.children[0]!.textContent) : '');
    if (![...app.content.querySelectorAll('.row')].some((r) => label(r) === 'Instrument'))
      ref.content.querySelectorAll('.row').forEach((r) => label(r) === 'Instrument' && r.remove());
  }
  html = ref.innerHTML;
  return html;
}

/** Compares normalised markup and, on a mismatch, reports only the first point of divergence. */
export function sameMarkup(actual: string, expected: string, opts: ParityOptions = {}): void {
  const a = norm(actual);
  const b = norm(
    applyParityDeviations(actual, [...SEED_WORDING, ...COPY_DEVIATIONS].reduce((html, [from, to]) => html.split(from).join(to), expected), opts),
  );
  if (a === b) return;
  let i = 0;
  while (i < a.length && a[i] === b[i]) i++;
  const cut = (s: string) => s.slice(Math.max(0, i - 80), i + 160);
  throw new Error(`markup differs at ${i}\n--- app:       ${cut(a)}\n--- reference: ${cut(b)}`);
}
