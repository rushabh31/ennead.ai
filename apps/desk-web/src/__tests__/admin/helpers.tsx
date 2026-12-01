/** Shared by the admin slice tests: the app against the Ennead mock server, and the reference page to compare with. */
import { act, fireEvent, render, waitFor } from '@testing-library/react';
import { afterEach } from 'vitest';
import App from '../../App';
import { resetClient } from '../../api/client';
import { createMock, installMock, type Mock } from '../../mocks';
import type { RouteKey } from '../../routes';
import { closeDialog } from '../../shell/dialog';
import { resetBook } from '../../theme/book';
import { setTheme } from '../../theme/theme';
import { ennead, toLiveBook, type EnneadState } from '../ennead-ref';

export { ennead, act, fireEvent };

let uninstall: (() => void) | undefined;
afterEach(() => {
  act(() => closeDialog());
  uninstall?.();
  uninstall = undefined;
  document.body.classList.remove('compact');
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

export interface Variant {
  theme?: 'light' | 'dark';
  env?: 'paper' | 'live';
  operatorEnabled?: boolean;
}

export async function mountRoute(route: RouteKey, variant: Variant = {}, prepare?: (mock: Mock) => void | Promise<void>) {
  resetBook();
  setTheme(variant.theme ?? 'light');
  const mock = createMock({ engine: 'ennead', operatorEnabled: variant.operatorEnabled });
  await prepare?.(mock);
  resetClient();
  uninstall?.();
  uninstall = installMock(mock);
  history.replaceState(null, '', '/#' + route);
  const view = render(<App />);
  await settled(mock);
  if (variant.env === 'live') {
    // the top bar's switch, as a user would use it
    await act(async () => void fireEvent.click(document.querySelector('[data-do=env][data-arg=live]')!));
    await settled(mock);
  }
  return { mock, view };
}

/** The reference's page for a route and variant, patched with `patch`. */
export const reference = (route: string, variant: Variant = {}, patch?: (s: EnneadState) => void) =>
  ennead({
    route,
    patch: (s) => {
      if (variant.theme) s.theme = variant.theme;
      if (variant.env === 'live') toLiveBook(s);
      patch?.(s);
    },
  });

/** Same markup, ignoring attribute order and style spacing. */
export function norm(html: string): string {
  const t = document.createElement('template');
  t.innerHTML = html;
  const walk = (n: Element) => {
    if (n.getAttribute('style') === '') n.removeAttribute('style');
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

export const mainHtml = () => $('#main').innerHTML;

export async function click(el: Element) {
  await act(async () => void fireEvent.click(el));
}
export async function change(el: Element, value: string) {
  await act(async () => void fireEvent.change(el, { target: { value } }));
}
export async function submit(el: Element) {
  await act(async () => void fireEvent.submit(el));
}

/** Compares normalised markup and reports the first point of divergence. `replace` lists accepted deviations. */
export function sameMarkup(actual: string, expected: string, replace: [string | RegExp, string][] = []): void {
  let b = expected;
  for (const [from, to] of replace) b = b.replace(from, to);
  // the mock's number inputs hold JS numbers ("2050"); the server's decimal strings carry two places ("2050.00")
  const probe = document.createElement('template');
  probe.innerHTML = b;
  probe.content.querySelectorAll<HTMLInputElement>('input[type=number]').forEach((i) => {
    if (/^\d+$/.test(i.getAttribute('value') ?? '')) i.setAttribute('value', i.getAttribute('value') + '.00');
  });
  b = probe.innerHTML;
  const x = norm(actual);
  const y = norm(b);
  if (x === y) return;
  let i = 0;
  while (i < x.length && x[i] === y[i]) i++;
  const cut = (s: string) => s.slice(Math.max(0, i - 100), i + 200);
  throw new Error(`markup differs at ${i}\n--- app:       ${cut(x)}\n--- reference: ${cut(y)}`);
}

export const text = (selector = '#main') => $(selector).textContent ?? '';
export const toastText = () => $('#toast').textContent ?? '';
export const buttonByText = (label: string) => {
  const b = [...document.querySelectorAll('button')].find((x) => x.textContent === label);
  if (!b) throw new Error('no button ' + label);
  return b as HTMLButtonElement;
};
