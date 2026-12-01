/** Renders the whole app against the mock layer. */
import { act, fireEvent, render, waitFor } from '@testing-library/react';
import App from '../../App';
import { resetClient } from '../../api/client';
import { createMock, installMock, type Mock } from '../../mocks';
import { resetUi } from '../../room/uiState';
import { closeDialog } from '../../shell/dialog';
import type { RouteKey } from '../../routes';

let uninstall: (() => void) | undefined;

afterEach(() => {
  act(() => closeDialog());
  uninstall?.();
  uninstall = undefined;
});

// The app is the Ennead app: by default it runs on the Ennead mock engine (both books, new endpoints).
export function useMock(mock: Mock = createMock({ engine: 'ennead' })): Mock {
  uninstall?.();
  resetClient();
  resetUi();
  uninstall = installMock(mock);
  return mock;
}

export const $ = <T extends Element = HTMLElement>(selector: string): T => {
  const el = document.querySelector<T>(selector);
  if (!el) throw new Error('missing ' + selector);
  return el;
};

/** Resolves once no request is in flight and nothing says it is loading. */
export async function settled(mock: Mock): Promise<void> {
  await waitFor(async () => {
    await act(() => new Promise((done) => setTimeout(done, 5)));
    expect(mock.pending()).toBe(0);
    expect(document.body.textContent).not.toContain('Loading…');
  });
}

export async function renderApp(route: RouteKey = 'desk', mock?: Mock) {
  const m = useMock(mock);
  history.replaceState(null, '', '/#' + route);
  const view = render(<App />);
  await settled(m);
  return { mock: m, view };
}

export async function navigate(mock: Mock, route: string) {
  await act(async () => {
    history.replaceState(null, '', '/#' + route);
    window.dispatchEvent(new HashChangeEvent('hashchange'));
  });
  await settled(mock);
}

export function buttonByText(text: string, root: ParentNode = document): HTMLButtonElement {
  const found = [...root.querySelectorAll('button')].find((b) => b.textContent === text);
  if (!found) throw new Error('no button ' + text);
  return found;
}

export async function press(mock: Mock, text: string, root: ParentNode = document) {
  await act(async () => {
    fireEvent.click(buttonByText(text, root));
  });
  await settled(mock);
}

export async function submit(mock: Mock, form: string) {
  await act(async () => {
    fireEvent.submit($(form));
  });
  await settled(mock);
}

export function setValue(selector: string, value: string) {
  fireEvent.change($(selector), { target: { value } });
}

export const toastText = () => ($('#toast').hidden ? '' : $('#toast').textContent);
