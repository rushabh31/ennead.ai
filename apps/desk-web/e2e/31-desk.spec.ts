/**
 * Desk layout at three widths (B §8, v8 addendum #4 and #10), app against the seeded reference.
 *   1280      .deskq and .qitem in two columns
 *   1024      both collapse to one column (<=1100px); .opp > .rank / .o-inst / .pill pinned to row 1
 *   390x844   the strip is a 2-column grid, .grow hidden, the button spans both columns; .qhead h1 is 20px
 * Layout is computed by the browser (jsdom cannot), so each fact is read on both pages and compared.
 */
import { expect, test, type Page } from '@playwright/test';
import { openView } from './driver';

const WIDTHS = [
  { width: 1280, height: 900 },
  { width: 1024, height: 900 },
  { width: 390, height: 844 },
] as const;

/** What the layout rules decide, as plain values. */
const facts = (page: Page) =>
  page.evaluate(() => {
    const cols = (sel: string) => {
      const el = document.querySelector(sel);
      return el ? getComputedStyle(el).gridTemplateColumns.split(' ').filter(Boolean).length : null;
    };
    const strip = document.querySelector<HTMLElement>('.strip');
    const btn = strip?.querySelector<HTMLElement>(':scope > .btn');
    const grow = strip?.querySelector<HTMLElement>(':scope > .grow');
    const h1 = document.querySelector<HTMLElement>('.qhead h1');
    const opp = document.querySelector<HTMLElement>('.panels .opp');
    const row = (sel: string) => {
      const el = opp?.querySelector<HTMLElement>(':scope > ' + sel);
      return el ? getComputedStyle(el).gridRowStart : null;
    };
    const order = strip ? [...strip.children].map((c) => (c.classList.contains('stat') ? 'stat' : c.classList.contains('grow') ? 'grow' : c.tagName.toLowerCase())) : [];
    return {
      deskq: cols('.deskq'),
      qitem: cols('.qitem'),
      stripDisplay: strip ? getComputedStyle(strip).display : null,
      stripCols: strip && getComputedStyle(strip).display === 'grid' ? cols('.strip') : null,
      growHidden: grow ? getComputedStyle(grow).display === 'none' : null,
      buttonSpans: btn ? getComputedStyle(btn).gridColumnStart === '1' && getComputedStyle(btn).gridColumnEnd === '-1' : null,
      h1Size: h1 ? getComputedStyle(h1).fontSize : null,
      oppRow1: opp ? [row('.rank'), row('.o-inst'), row('.pill')].every((r) => r === '1') : null,
      order,
    };
  });

for (const vp of WIDTHS)
  test(`[desk][${vp.width}] layout matches the reference`, async ({ browser }) => {
    const opts = { viewport: vp, locale: 'en-US', timezoneId: 'America/New_York' };
    const [rc, ac] = [await browser.newContext(opts), await browser.newContext(opts)];
    try {
      const [ref, app] = [await rc.newPage(), await ac.newPage()];
      await Promise.all([
        openView(ref, { target: 'ref', route: 'desk', view: {}, seed: true, clock: 'fixed' }),
        openView(app, { target: 'app', route: 'desk', view: {}, seed: false, clock: 'fixed' }),
      ]);
      const [r, a] = [await facts(ref), await facts(app)];
      expect(a).toEqual(r);
      // the facts the addendum names, so a reference change cannot pass silently
      expect(a.order.slice(-2)).toEqual(['grow', 'button']);
      if (vp.width === 1280) {
        expect(a.deskq).toBe(2);
        expect(a.qitem).toBe(2);
      }
      if (vp.width <= 1100) {
        expect(a.deskq).toBe(1);
        expect(a.qitem).toBe(1);
        expect(a.oppRow1).toBe(true);
      }
      if (vp.width <= 760) {
        expect(a.stripCols).toBe(2);
        expect(a.growHidden).toBe(true);
        expect(a.buttonSpans).toBe(true);
        expect(a.h1Size).toBe('20px');
      }
    } finally {
      await rc.close();
      await ac.close();
    }
  });
