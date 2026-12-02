// @vitest-environment jsdom
/** Ennead_10 brand: the rail link and the phone brand carry the reference's animated logo and wordmark, same markup. */
import { describe, expect, test } from 'vitest';
import { setTheme } from '../../theme/theme';
import { ennead } from '../ennead-ref';
import { renderApp } from '../helpers/app';

const canon = (html: string) =>
  html
    .replace(/style="([^"]*)"/g, (_m, s: string) => 'style="' + s.replace(/\s*([:;])\s*/g, '$1').replace(/;$/, '') + '"')
    // jsdom prints a colour the app set as rgb(r, g, b); the mock's markup keeps the hex it wrote
    .replace(/rgb\((\d+),\s*(\d+),\s*(\d+)\)/g, (_m, r: string, g: string, b: string) => '#' + [r, g, b].map((n) => Number(n).toString(16).padStart(2, '0')).join('').toUpperCase())
    .replace(/\s+/g, ' ');

describe('brand markup equals the reference', () => {
  for (const theme of ['light', 'dark'] as const)
    test(`rail and phone brand (${theme})`, async () => {
      setTheme(theme);
      await renderApp('desk');
      const ref = await ennead({ route: 'desk', patch: (s) => void (s.theme = theme) });
      const app = (sel: string) => canon(document.querySelector(sel)!.innerHTML);
      const want = (sel: string) => canon(ref.document.querySelector(sel)!.innerHTML);
      expect(app('#nav a.brand')).toBe(want('#nav a.brand'));
      expect(app('#mbrand')).toBe(want('#mbrand'));
      expect(document.querySelector('#nav a.brand')!.getAttribute('aria-label')).toBe('Ennead AI home');
      expect(document.querySelectorAll('#nav a.brand circle').length).toBe(10);
      ref.close();
      setTheme('light');
    });
});
