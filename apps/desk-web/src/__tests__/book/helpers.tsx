/** Shared by the admin slice tests: the app against the Ennead mock server, and the reference page to compare with. */
import { act, fireEvent, render, waitFor } from '@testing-library/react';
import { afterEach } from 'vitest';
import type { ComponentType } from 'react';
import Mandates from '../../screens/mandates';
import Orders from '../../screens/orders';
import Performance from '../../screens/performance';
import Receipts from '../../screens/receipts';
import { DialogHost } from '../../shell/dialog';
import { StoreProvider, useStore } from '../../state/store';
import { useEffect, useState } from 'react';
import { resetClient } from '../../api/client';
import { createMock, installMock, type Mock } from '../../mocks';
import type { RouteKey } from '../../routes';
import { closeDialog } from '../../shell/dialog';
import { resetBook, setEnv } from '../../theme/book';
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

/**
 * The book slice's screens inside a minimal shell (main, dialog, toast, announce): the same host elements
 * as App, without the other slices' screens, so these tests do not depend on them.
 */
const SCREENS: Partial<Record<RouteKey, ComponentType>> = { orders: Orders, receipts: Receipts, mandates: Mandates, performance: Performance };

/** Switches the store to the live book before the screen mounts (the shell's env switch). */
function Book({ env, children }: { env?: 'paper' | 'live'; children: React.ReactNode }) {
  const { setMode } = useStore();
  const [ready, setReady] = useState(env !== 'live');
  useEffect(() => {
    if (env === 'live') {
      setMode('live');
      setReady(true);
    }
  }, [env, setMode]);
  return ready ? <>{children}</> : null;
}

function Host({ route, env }: { route: RouteKey; env?: 'paper' | 'live' }) {
  const Screen = SCREENS[route]!;
  return (
    <StoreProvider>
      <main id="main">
        <Book env={env}>
          <Screen />
        </Book>
      </main>
      <dialog id="dialog">
        <h2 id="dialogTitle" />
        <div id="dialogBody" />
      </dialog>
      <div id="toast" hidden />
      <div id="announce" />
      <DialogHost />
    </StoreProvider>
  );
}

export async function mountRoute(route: RouteKey, variant: Variant = {}, prepare?: (mock: Mock) => void | Promise<void>) {
  resetBook();
  setTheme(variant.theme ?? 'light');
  const mock = createMock({ engine: 'ennead', operatorEnabled: variant.operatorEnabled });
  await prepare?.(mock);
  if (variant.env === 'live') setEnv('live');
  resetClient();
  uninstall?.();
  uninstall = installMock(mock);
  history.replaceState(null, '', '/#' + route);
  const view = render(<Host route={route} env={variant.env} />);
  await settled(mock);
  return { mock, view };
}

/** The reference's page for a route and variant, patched with `patch`. */
const BANNER = /^<div class="attn-item">.*?<\/a><\/div>/;
/** The reference's `main()` without the shell's "Live trading is locked" banner (the shell slice's, not the screen's). */
export const screenOf = (html: string) => html.replace(BANNER, '');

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

export const dialogHtml = () => $('#dialogBody').innerHTML;
export const dialogTitle = () => $('#dialogTitle').textContent ?? '';
export const input = (selector: string, value: string) => change($(selector), value);

/** Reference run statuses -> mock-server driver (the seeded paper run R-1042). */
export const driveTo = (status: 'Accepted' | 'Partial fill' | 'Open' | 'Exiting' | 'Closed' | 'Declined') => (mock: Mock) => {
  if (status === 'Declined') return mock.finishRun('Declined');
  if (status === 'Closed') return mock.finishRun('Closed');
  void mock.approveSeed();
  mock.advance({ Accepted: 11, 'Partial fill': 12, Open: 13, Exiting: 20 }[status]);
};
