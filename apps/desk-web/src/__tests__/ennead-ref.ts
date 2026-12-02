/**
 * Runs the Ennead_10 reference mock (docs/design/ennead-v10-reference.html) in jsdom so unit tests can
 * compare a screen's markup with the reference. Run from apps/desk-web. Shared by every screen
 * slice: do not edit it for one slice's needs, wrap it in your own test helper instead.
 *
 * The mock keeps its state in localStorage under `ennead-desk-v3` (shape: its `initial()`), so a
 * test seeds state by passing `patch`, which receives the mock's own initial state to mutate.
 */
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { JSDOM, VirtualConsole } from 'jsdom';

const HTML = resolve(process.cwd(), '../../docs/design/ennead-v10-reference.html');
export const ENNEAD_STATE_KEY = 'ennead-desk-v3';

const tick = () => new Promise<void>((done) => setTimeout(done, 0));

/** The mock's state object. Left loose on purpose: it is the reference's shape, not the app's. */
export type EnneadState = Record<string, any>;

export interface EnneadOptions {
  route?: string;
  /** Mutate the mock's `initial()` state before it renders (theme, env, runs, live, ...). */
  patch?: (state: EnneadState) => void;
  /**
   * Keep Ennead_10's own seed (the mandate on Automatic execution and an automatic run mid-research). By default the
   * Ennead_8 seed (Review every proposal, a proposal waiting) is restored, so the tests written against v8 behaviour
   * keep their start state; v10 changed only the mock's seed there, not the screens they compare.
   */
  native?: boolean;
}

/** The v8 seed of the mock's `initial()`, which v10 replaced (mock-only change: the app has no such fixture). */
function restoreV8Seed(state: EnneadState): void {
  state.mandates[0].authority = 'Review every proposal';
  state.runs = [{ id: 'R-1042', mandate: 'm1', status: 'Review ready', created: '2026-11-20T15:10:00Z', profiles: null, auto: false }];
  state.activity = [{ time: '2026-11-20T15:10:00Z', message: 'R-1042 · KITE proposal ready for review', kind: 'Research' }];
}

export interface EnneadPage {
  dom: JSDOM;
  document: Document;
  /** Markup of `#main`. */
  main(): string;
  /** Click the first element with this `data-do` (and `data-arg` when given), then settle. */
  act(action: string, arg?: string): Promise<void>;
  /** Markup and text of the open dialog; throws if none is open. */
  dialog(): { title: string; html: string; text: string };
  close(): void;
}

function build(route: string, stored: string | null): { dom: JSDOM; errors: Error[] } {
  const errors: Error[] = [];
  const virtualConsole = new VirtualConsole();
  virtualConsole.on('jsdomError', (e) => {
    if (!/not implemented/i.test(e.message)) errors.push(e);
  });
  const dom = new JSDOM(readFileSync(HTML, 'utf8'), {
    url: 'http://localhost/#' + route,
    runScripts: 'dangerously',
    pretendToBeVisual: true,
    virtualConsole,
    beforeParse(window) {
      const dialog = window.HTMLDialogElement.prototype;
      dialog.showModal = function (this: HTMLDialogElement) {
        this.setAttribute('open', '');
      };
      dialog.close = function (this: HTMLDialogElement) {
        this.removeAttribute('open');
        this.dispatchEvent(new window.Event('close'));
      };
      window.scrollTo = () => {};
      // v8 scripts call these at load; jsdom has neither.
      Object.defineProperty(window, 'matchMedia', {
        configurable: true,
        writable: true,
        value: () => ({
          matches: false,
          media: '',
          addEventListener() {},
          removeEventListener() {},
          addListener() {},
          removeListener() {},
        }),
      });
      window.Element.prototype.scrollIntoView = function () {};
      window.structuredClone = <T>(value: T): T => window.JSON.parse(JSON.stringify(value)) as T;
      if (stored !== null) window.localStorage.setItem(ENNEAD_STATE_KEY, stored);
    },
  });
  return { dom, errors };
}

/** Load the reference at a route, optionally with patched state. */
export async function ennead(options: EnneadOptions = {}): Promise<EnneadPage> {
  const route = options.route ?? 'desk';
  let stored: string | null = null;
  if (options.patch || !options.native) {
    // First pass: let the mock write nothing, read its own initial() to patch.
    const probe = build('desk', null);
    await tick();
    const initial = (probe.dom.window as unknown as { eval(code: string): unknown }).eval('JSON.stringify(initial())') as string;
    probe.dom.window.close();
    const state = JSON.parse(initial) as EnneadState;
    if (!options.native) restoreV8Seed(state);
    options.patch?.(state);
    stored = JSON.stringify(state);
  }
  const { dom, errors } = build(route, stored);
  await tick();
  if (errors.length) throw errors[0];
  const document = dom.window.document;
  return {
    dom,
    document,
    main: () => document.querySelector('#main')?.innerHTML ?? '',
    async act(action, arg) {
      const target = [...document.querySelectorAll<HTMLElement>(`[data-do="${action}"]`)].find(
        (el) => arg === undefined || el.getAttribute('data-arg') === arg,
      );
      if (!target) throw new Error(`no [data-do="${action}"]${arg === undefined ? '' : ` with data-arg="${arg}"`} on #${route}`);
      target.click();
      await tick();
      if (errors.length) throw errors[0];
    },
    dialog() {
      const dialog = document.querySelector('#dialog');
      if (!dialog?.hasAttribute('open')) throw new Error('no dialog is open');
      return {
        title: document.querySelector('#dialogTitle')?.textContent ?? '',
        html: document.querySelector('#dialogBody')?.innerHTML ?? '',
        text: dialog.textContent ?? '',
      };
    },
    close: () => dom.window.close(),
  };
}

/** Swap the mock's books the way its own `switchEnv('live')` does. */
export function toLiveBook(state: EnneadState): void {
  const other = state.other;
  state.other = { runs: state.runs, mandates: state.mandates };
  state.runs = other.runs;
  state.mandates = other.mandates;
  state.env = 'live';
}
