/**
 * Runs the reference prototype (docs/requirements/Vector-Trading-Desk.html) in jsdom with an empty
 * localStorage, to produce golden text. Run from apps/desk-web. Frozen.
 *
 * The prototype stamps its seeded activity with the current time, so freeze or mask clock-dependent
 * text when comparing the desk and audit screens.
 */
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { JSDOM, VirtualConsole } from 'jsdom';

const HTML = resolve(process.cwd(), '../../docs/requirements/Vector-Trading-Desk.html');

const tick = () => new Promise<void>((done) => setTimeout(done, 0));

async function load(route: string): Promise<{ dom: JSDOM; errors: Error[] }> {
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
      };
      window.scrollTo = () => {};
      // Browser globals the prototype uses that jsdom lacks. The prototype state is plain JSON.
      window.structuredClone = <T>(value: T): T => window.JSON.parse(JSON.stringify(value)) as T;
      window.HTMLCanvasElement.prototype.getContext = () => null;
    },
  });
  await tick();
  if (errors.length) throw errors[0];
  return { dom, errors };
}

/** `#main.textContent` of a prototype route. */
export async function prototypeMainText(route: string): Promise<string> {
  const { dom } = await load(route);
  const text = dom.window.document.querySelector('#main')?.textContent ?? '';
  dom.window.close();
  return text;
}

/**
 * Triggers the prototype `data-do` action and returns the dialog's text. `route` is the screen the
 * action is pressed on and `arg` its `data-arg`.
 */
export async function prototypeDialogText(action: string, options: { route?: string; arg?: string } = {}): Promise<string> {
  const { dom, errors } = await load(options.route ?? 'desk');
  const { document } = dom.window;
  const matches = (el: Element) => options.arg === undefined || el.getAttribute('data-arg') === options.arg;
  let target = [...document.querySelectorAll<HTMLElement>(`[data-do="${action}"]`)].find(matches);
  if (!target) {
    target = document.createElement('button');
    target.dataset.do = action;
    target.dataset.arg = options.arg ?? '';
    document.querySelector('#main')!.append(target);
  }
  target.click();
  await tick();
  if (errors.length) throw errors[0];
  const dialog = document.querySelector('#dialog');
  if (!dialog?.hasAttribute('open')) throw new Error(`action ${action} did not open a dialog`);
  const text = dialog.textContent ?? '';
  dom.window.close();
  return text;
}
