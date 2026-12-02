/**
 * Drives the single `#dialog` element of the shell (reference `modal` / `closeModal`).
 *
 * The shell renders `<dialog id="dialog">` with an empty `#dialogBody`, and mounts `<DialogHost />`
 * once, inside the store provider, so dialog bodies see the same React context as the screens.
 * The close button and route changes call `closeDialog()`.
 */
import { createElement, Fragment, useEffect, useSyncExternalStore, type ReactNode } from 'react';
import { createPortal } from 'react-dom';

type State = { body: ReactNode; id: number; focus?: string } | null;

/** `focus`: a selector inside the body to focus on open (else the first field); `returnTo`: where focus goes on close. */
export interface DialogOptions {
  focus?: string;
  returnTo?: Element | null;
}

let state: State = null;
let nextId = 0;
let lastFocus: Element | null = null;
const listeners = new Set<() => void>();

function publish(next: State): void {
  state = next;
  listeners.forEach((l) => l());
}

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => void listeners.delete(listener);
};

const element = () => document.querySelector<HTMLDialogElement>('#dialog');

export function openDialog(title: string, body: ReactNode, opts: DialogOptions = {}): void {
  const dialog = element();
  if (!dialog) return;
  // an explicit opener wins (Safari does not focus a clicked button); it lasts until this dialog closes
  if (!dialog.open) lastFocus = opts.returnTo ?? document.activeElement;
  const heading = document.querySelector('#dialogTitle');
  if (heading) heading.textContent = title;
  publish({ body, id: ++nextId, focus: opts.focus });
  if (!dialog.open) {
    // jsdom has no modal dialogs
    if (typeof dialog.showModal === 'function') dialog.showModal();
    else dialog.setAttribute('open', '');
  }
}

/** Replaces the title of the open dialog (a body that learns more after it loads, such as the account-wide flatten plan). */
export function setDialogTitle(title: string): void {
  const heading = document.querySelector('#dialogTitle');
  if (heading) heading.textContent = title;
}

export function closeDialog(): void {
  const dialog = element();
  if (dialog?.open) {
    if (typeof dialog.close === 'function') dialog.close();
    else dialog.removeAttribute('open');
  }
  if (state) publish(null);
}

export function DialogHost(): ReactNode {
  const current = useSyncExternalStore(subscribe, () => state);
  useEffect(() => {
    const dialog = element();
    // Escape closes natively; drop the body then too. The event is queued, so ignore it when
    // the dialog has been reopened in the meantime.
    const onClose = () => {
      if (element()?.open) return;
      publish(null);
      if (lastFocus && document.contains(lastFocus)) (lastFocus as HTMLElement).focus?.({ preventScroll: true });
      lastFocus = null;
    };
    dialog?.addEventListener('close', onClose);
    return () => {
      dialog?.removeEventListener('close', onClose);
      // no publish(null) here: a remount (StrictMode) must not drop a dialog opened by the first keystroke
    };
  }, []);
  const id = current?.id;
  const focus = current?.focus;
  // focus the first field of a freshly opened body, else the close button (reference `modal`); `focus` overrides
  useEffect(() => {
    if (id === undefined) return;
    const dialog = element();
    const wanted = focus ? dialog?.querySelector<HTMLElement>('#dialogBody ' + focus) : null;
    const first = wanted ?? dialog?.querySelector<HTMLElement>('#dialogBody input,#dialogBody select,#dialogBody button,#dialogBody a');
    (first ?? dialog?.querySelector<HTMLElement>('[data-do=close]'))?.focus();
  }, [id, focus]);
  const target = document.querySelector('#dialogBody');
  if (!current || !target) return null;
  return createPortal(createElement(Fragment, { key: current.id }, current.body), target);
}
