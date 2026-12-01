/** Test helpers of the Agent Room slice: the app on the Ennead mock server, and markup normalisation against the reference. */
import { act, fireEvent, render, waitFor } from '@testing-library/react';
import { afterEach, expect } from 'vitest';
import App from '../../App';
import { apiX, resetClient } from '../../api/client';
import { createMock, installMock, type Mock } from '../../mocks';
import { resetUi } from '../../room/uiState';
import { closeDialog } from '../../shell/dialog';
import { resetBook, setEnv } from '../../theme/book';
import { setTheme } from '../../theme/theme';

let uninstall: (() => void) | undefined;
let unmount: (() => void) | undefined;

afterEach(() => {
  act(() => closeDialog());
  unmount?.();
  unmount = undefined;
  uninstall?.();
  uninstall = undefined;
  resetBook();
  setTheme('light');
  document.body.className = '';
});

export const $ = <T extends Element = HTMLElement>(selector: string, root: ParentNode = document): T => {
  const el = root.querySelector<T>(selector);
  if (!el) throw new Error('missing ' + selector);
  return el;
};

export async function settled(mock: Mock): Promise<void> {
  await waitFor(async () => {
    await act(() => new Promise((done) => setTimeout(done, 5)));
    expect(mock.pending()).toBe(0);
    expect(document.querySelector('#roomLive')?.textContent ?? '').not.toBe('');
  }, { timeout: 5000 });
}

export interface RoomOptions {
  env?: 'paper' | 'live';
  theme?: 'light' | 'dark';
  /** drive the mock before the app renders */
  prepare?: (mock: Mock) => void | Promise<void>;
  mock?: Mock;
  /** wait for every request to finish (default true; false when a test holds one) */
  settle?: boolean;
}

export async function renderRoom(options: RoomOptions = {}) {
  // a second render in one test is a fresh page: the first app goes away
  unmount?.();
  unmount = undefined;
  uninstall?.();
  resetClient();
  resetUi();
  resetBook();
  setTheme(options.theme ?? 'light');
  if (options.env === 'live') setEnv('live');
  const mock = options.mock ?? createMock({ engine: 'ennead' });
  uninstall = installMock(mock);
  if (options.theme === 'dark') {
    // the theme is a workspace preference now
    const prefs = await apiX.getPreferences();
    await apiX.putPreferences({ ...prefs, theme: 'dark' });
  }
  await options.prepare?.(mock);
  history.replaceState(null, '', '/#room');
  const view = render(<App />);
  unmount = view.unmount;
  if (options.settle !== false) await settled(mock);
  return { mock, view };
}

export const tick = (ms = 5) => act(() => new Promise<void>((done) => setTimeout(done, ms)));
export const click = (el: Element) => act(async () => void fireEvent.click(el));

// ---- normalisation ---------------------------------------------------------------------------------------------

const roundNumbers = (v: string) =>
  v.replace(/-?\d*\.?\d+/g, (n) => {
    const x = Math.round(parseFloat(n) * 10) / 10;
    return String(x);
  });

function canonicalStyle(style: string): string {
  return style
    .split(';')
    .map((d) => d.trim())
    .filter(Boolean)
    .map((d) => {
      const i = d.indexOf(':');
      const prop = d.slice(0, i).trim().toLowerCase();
      const value = d
        .slice(i + 1)
        .trim()
        .toLowerCase()
        .replace(/#([0-9a-f])([0-9a-f])([0-9a-f])\b/g, '#$1$1$2$2$3$3')
        .replace(/#([0-9a-f]{6})\b/g, (_, h: string) => `rgb(${parseInt(h.slice(0, 2), 16)},${parseInt(h.slice(2, 4), 16)},${parseInt(h.slice(4), 16)})`)
        .replace(/\s*,\s*/g, ',')
        .replace(/\s+/g, ' ')
        .replace(/\b0px\b/g, '0')
        .replace(/\s*!important/, '')
        // jsdom folds calc(100% - 63.2%) to calc(36.8%)
        .replace(/calc\(100% - ([\d.]+)%\)/g, (_, x: string) => `calc(${100 - parseFloat(x)}%)`);
      // jsdom expands `flex: 18` to `18 1 0%`
      return prop + ':' + roundNumbers(prop === 'flex' ? value.replace(/ 1 0%$/, '') : value);
    })
    .sort()
    .join(';');
}

/** Same DOM, modulo attribute order, style serialisation (numbers rounded to 0.1) and the listed `drop` selectors. */
export function normalize(html: string, replace: [RegExp, string][] = []): string {
  const t = document.createElement('template');
  t.innerHTML = html;
  const walk = (n: Element) => {
    const attrs = [...n.attributes].map((a) => [a.name, a.value] as const);
    for (const [k] of attrs) n.removeAttribute(k);
    for (const [k, v] of attrs.sort(([a], [b]) => a.localeCompare(b))) {
      if (k === 'style') {
        const c = canonicalStyle(v);
        if (c) n.setAttribute(k, c);
      } else n.setAttribute(k, v);
    }
    [...n.children].forEach(walk);
  };
  [...t.content.children].forEach(walk);
  let out = t.innerHTML;
  for (const [re, to] of replace) out = out.replace(re, to);
  return out;
}

/** First point where two strings differ, with context, so a failure names the element. */
export function firstDiff(a: string, b: string, span = 160): string {
  if (a === b) return '';
  let i = 0;
  while (i < a.length && a[i] === b[i]) i++;
  const from = Math.max(0, i - 80);
  return `at ${i}\nAPP: …${a.slice(from, from + span)}\nREF: …${b.slice(from, from + span)}`;
}
