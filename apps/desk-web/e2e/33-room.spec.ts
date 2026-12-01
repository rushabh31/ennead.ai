/**
 * Agent Room layout on phones (v8 addendum #5, #6, #7), app against the reference at 390x844 and at desktop width.
 *   run head   a 2-column grid; .inst and Flatten span both columns; .grow and the sigil hidden; tick and price 22px
 *   room top   a grid: run select row 1 col 1, "New research run" row 1 col 2, the view .seg spans row 2
 *   handles    the smaller .drag (right 2px, 24px tall)
 * Layout is computed by the browser (jsdom cannot), so each fact is read on both pages and compared.
 */
import { expect, test, type Page } from '@playwright/test';
import { openView } from './driver';

const WIDTHS = [
  { width: 1280, height: 900 },
  { width: 390, height: 844 },
] as const;

const facts = (page: Page) =>
  page.evaluate(() => {
    const cs = (el: Element | null | undefined) => (el ? getComputedStyle(el) : null);
    const head = document.querySelector<HTMLElement>('#roomLive .runhead');
    const top = document.querySelector<HTMLElement>('.roomtop');
    const drag = document.querySelector<HTMLElement>('#drag-stop');
    const kids = (el: HTMLElement | null) =>
      el ? [...el.children].map((c) => c.tagName.toLowerCase() + '.' + [...c.classList].sort().join('.')) : [];
    const span = (el: Element | null | undefined) => {
      const s = cs(el);
      return s ? s.gridColumnStart + '/' + s.gridColumnEnd : null;
    };
    const area = (el: Element | null | undefined) => {
      const s = cs(el);
      return s ? [s.gridRowStart, s.gridColumnStart, s.gridColumnEnd].join(' ') : null;
    };
    return {
      headDisplay: cs(head)?.display ?? null,
      headCols: cs(head)?.display === 'grid' ? cs(head)!.gridTemplateColumns.split(' ').filter(Boolean).length : null,
      instSpan: span(head?.querySelector(':scope > .inst')),
      flattenSpan: span(head?.querySelector(':scope > .btn')),
      growHidden: cs(head?.querySelector(':scope > .grow'))?.display === 'none',
      tick: cs(head?.querySelector('.tick'))?.fontSize ?? null,
      px: cs(head?.querySelector('.px'))?.fontSize ?? null,
      topDisplay: cs(top)?.display ?? null,
      label: area(top?.querySelector(':scope > label')),
      seg: area(top?.querySelector(':scope > .seg')),
      newRun: area(top?.querySelector(':scope > .btn')),
      segButtonHeight: cs(top?.querySelector('.seg button'))?.minHeight ?? null,
      dragRight: cs(drag)?.right ?? null,
      dragHeight: cs(drag)?.height ?? null,
      headOrder: kids(head).map((k) => k.split('.')[1]),
      topOrder: kids(top).map((k) => k.split('.')[0] + (k.includes('seg') ? '.seg' : k.includes('grow') ? '.grow' : '')),
    };
  });

for (const vp of WIDTHS)
  test(`[room][${vp.width}] run head, room top and handles match the reference`, async ({ browser }) => {
    const opts = { viewport: vp, locale: 'en-US', timezoneId: 'America/New_York' };
    const [rc, ac] = [await browser.newContext(opts), await browser.newContext(opts)];
    try {
      const [ref, app] = [await rc.newPage(), await ac.newPage()];
      await Promise.all([
        openView(ref, { target: 'ref', route: 'room', view: {}, seed: false, clock: 'fixed' }),
        openView(app, { target: 'app', route: 'room', view: {}, seed: false, clock: 'fixed' }),
      ]);
      const [r, a] = [await facts(ref), await facts(app)];
      expect(a).toEqual(r);
      // the DOM order the v8 phone grids place
      expect(a.topOrder).toEqual(['label', 'div.seg', 'span.grow', 'button']);
      expect(a.headOrder[0]).toBe('inst');
      expect(a.headOrder.at(-1)).toBe('btn');
    } finally {
      await rc.close();
      await ac.close();
    }
  });
