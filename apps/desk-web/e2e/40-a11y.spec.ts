/**
 * Accessibility, for every route in both themes (axe is not installed, so the checks are programmatic and
 * deliberately close to what axe's core rules assert). Names: `[route][theme][a11y]`, plus `[a11y]` keyboard tests.
 * Known facts of the reference, kept as expectations so the port must match them (not "fixed" here):
 *   - the Agent Room has no <h1>  (NO_H1)
 */
import { expect, test } from './fixtures';
import { openView } from './driver';
import { ROUTES, THEMES } from './env';
import { dialog } from './flows';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { ROOT } from './env';

/**
 * Text that fails WCAG AA contrast in the reference itself (design facts, e.g. the idle "Paper" switch label in the
 * light theme). They are a ratchet, not a pass: a screen may show these and no others. Recorded from the reference with
 *   PARITY_A11Y_RECORD=1 pnpm exec playwright test --project=a11y-ref --workers=1 --grep 'a11y\]$'
 */
const KNOWN_FILE = resolve(ROOT, 'tests/ui-parity/a11y-known-contrast.json');
const known: Record<string, string[]> = existsSync(KNOWN_FILE) ? JSON.parse(readFileSync(KNOWN_FILE, 'utf8')) : {};

const NO_H1 = new Set<string>(['room']);

/** Runs in the page. Returns problems as strings. */
function audit() {
  const problems: string[] = [];
  const text = (el: Element) => (el.textContent ?? '').replace(/\s+/g, ' ').trim();
  const where = (el: Element) => el.tagName.toLowerCase() + (el.className && typeof el.className === 'string' ? '.' + el.className.trim().split(/\s+/).join('.') : '') + ' "' + text(el).slice(0, 40) + '"';
  const visible = (el: Element) => {
    const r = el.getBoundingClientRect();
    const cs = getComputedStyle(el);
    return r.width > 0 && r.height > 0 && cs.visibility !== 'hidden' && cs.display !== 'none';
  };
  const labelledText = (el: Element) =>
    (el.getAttribute('aria-labelledby') ?? '').split(/\s+/).map((id) => document.getElementById(id)?.textContent ?? '').join(' ').trim();
  const nameOf = (el: Element): string => {
    const aria = el.getAttribute('aria-label')?.trim();
    if (aria) return aria;
    const by = labelledText(el);
    if (by) return by;
    const input = el as HTMLInputElement;
    if (input.labels?.length) return [...input.labels].map(text).join(' ').trim();
    if (el.tagName === 'INPUT' && ['button', 'submit'].includes(input.type) && input.value) return input.value;
    const t = text(el);
    if (t) return t;
    return el.getAttribute('title')?.trim() ?? el.getAttribute('placeholder')?.trim() ?? '';
  };

  for (const el of document.querySelectorAll('a[href], button, input:not([type=hidden]), select, textarea, [role=button], [role=switch], [role=slider], [role=link]'))
    if (visible(el) && !nameOf(el)) problems.push('no accessible name: ' + where(el));

  const ids = new Map<string, number>();
  for (const el of document.querySelectorAll('[id]')) ids.set(el.id, (ids.get(el.id) ?? 0) + 1);
  for (const [id, n] of ids) if (n > 1) problems.push(`duplicate id #${id} x${n}`);

  for (const el of document.querySelectorAll('[aria-labelledby],[aria-describedby],[aria-controls]'))
    for (const attr of ['aria-labelledby', 'aria-describedby', 'aria-controls'])
      for (const id of (el.getAttribute(attr) ?? '').split(/\s+/).filter(Boolean))
        if (!document.getElementById(id)) problems.push(`${attr} -> #${id} does not exist (${where(el)})`);

  for (const el of document.querySelectorAll('[role=switch]')) if (!el.hasAttribute('aria-checked')) problems.push('switch without aria-checked: ' + where(el));
  for (const el of document.querySelectorAll('[aria-pressed]')) if (!['true', 'false', 'mixed'].includes(el.getAttribute('aria-pressed')!)) problems.push('bad aria-pressed: ' + where(el));
  for (const el of document.querySelectorAll('img:not([alt])')) problems.push('img without alt');
  for (const el of document.querySelectorAll('svg')) {
    if (!visible(el)) continue;
    const hidden = el.closest('[aria-hidden="true"]');
    if (!hidden && !el.getAttribute('aria-label') && !el.querySelector('title') && el.getAttribute('role') !== 'img' && !nameOf(el.parentElement!)) problems.push('svg exposed without a name: ' + where(el.parentElement!));
  }
  for (const th of document.querySelectorAll('table')) if (!th.querySelector('th')) problems.push('table without header cells');
  for (const el of document.querySelectorAll('nav, aside, section.card[aria-label]')) if (el.tagName === 'NAV' && !el.getAttribute('aria-label') && !el.getAttribute('aria-labelledby')) problems.push('nav without a label');

  const landmarks = { main: document.querySelectorAll('main').length, banner: document.querySelectorAll('header').length };
  if (landmarks.main !== 1) problems.push(`${landmarks.main} <main> landmarks`);
  if (!document.documentElement.lang) problems.push('<html> has no lang');
  if (!document.title.trim()) problems.push('empty <title>');
  return problems;
}

/** Contrast of visible text (WCAG AA). Elements over gradients or images are skipped, not guessed. */
function contrast() {
  type C = [number, number, number, number];
  const parse = (s: string): C => {
    const m = s.match(/rgba?\(([^)]+)\)/);
    if (!m) return [0, 0, 0, 0];
    const p = m[1]!.split(/[ ,/]+/).filter(Boolean).map(Number);
    return [p[0]!, p[1]!, p[2]!, p[3] ?? 1];
  };
  const over = (top: C, bottom: C): C => {
    const a = top[3] + bottom[3] * (1 - top[3]);
    if (a === 0) return [0, 0, 0, 0];
    return [0, 1, 2].map((i) => (top[i]! * top[3] + bottom[i]! * bottom[3] * (1 - top[3])) / a).concat(a) as C;
  };
  const lum = ([r, g, b]: C) => {
    const f = (v: number) => ((v /= 255) <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
    return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b);
  };
  const bad: string[] = [];
  let checked = 0;
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  const seen = new Set<Element>();
  for (let n = walker.nextNode(); n; n = walker.nextNode()) {
    const el = n.parentElement;
    if (!el || seen.has(el) || !(n.nodeValue ?? '').trim()) continue;
    seen.add(el);
    if (el.closest('script,style,svg,[aria-hidden="true"],.sr,.skip,dialog:not([open])')) continue;
    const cs = getComputedStyle(el);
    const r = el.getBoundingClientRect();
    if (cs.visibility === 'hidden' || cs.display === 'none' || r.width === 0 || r.height === 0) continue;
    let bg: C = [0, 0, 0, 0];
    let skip = false;
    let opacity = 1;
    for (let a: Element | null = el; a; a = a.parentElement) {
      const s = getComputedStyle(a);
      opacity *= Number(s.opacity);
      if (s.backgroundImage !== 'none') {
        skip = true;
        break;
      }
      bg = over(bg, parse(s.backgroundColor));
      if (bg[3] >= 0.999) break;
    }
    if (skip) continue;
    if (bg[3] < 0.999) bg = over(bg, [255, 255, 255, 1]);
    const fg0 = parse(cs.color);
    const fg = over([fg0[0], fg0[1], fg0[2], fg0[3] * opacity], bg);
    const [l1, l2] = [lum(fg), lum(bg)];
    const ratio = (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
    const size = parseFloat(cs.fontSize);
    const large = size >= 24 || (size >= 18.66 && Number(cs.fontWeight) >= 700);
    checked++;
    if (ratio < (large ? 3 : 4.5) && (el as HTMLElement).matches(':not(:disabled)'))
      bad.push(`${ratio.toFixed(2)}:1 ${el.tagName.toLowerCase()}.${String(el.className).trim().split(/\s+/).join('.')} "${(n.nodeValue ?? '').trim().slice(0, 30)}"`);
  }
  return { checked, bad };
}

for (const route of ROUTES)
  for (const theme of THEMES) {
    test(`[${route}][${theme}][a11y]`, async ({ page, target }) => {
      await openView(page, { target, route, view: { theme }, seed: false, clock: 'fixed' });
      const h1 = await page.locator('#main h1').count();
      expect(h1, NO_H1.has(route) ? 'the reference has no h1 here' : 'one h1 per screen').toBe(NO_H1.has(route) ? 0 : 1);
      expect.soft(await page.evaluate(audit), 'structure and names').toEqual([]);
      const c = await page.evaluate(contrast);
      const key = `${route}/${theme}`;
      const items = [...new Set(c.bad.map((b) => b.replace(/^[\d.]+:1 /, '')))].sort();
      if (process.env.PARITY_A11Y_RECORD === '1') {
        const current = existsSync(KNOWN_FILE) ? JSON.parse(readFileSync(KNOWN_FILE, 'utf8')) : {};
        writeFileSync(KNOWN_FILE, JSON.stringify({ ...current, [key]: items }, null, 1) + '\n');
      } else {
        const fresh = items.filter((i) => !(known[key] ?? []).includes(i));
        expect.soft(fresh, `text contrast AA, beyond the reference's own known failures (${c.checked} text elements checked)`).toEqual([]);
      }
      // reflow: no horizontal scroll at 200% zoom (a 720 px wide CSS viewport) and on a phone
      for (const width of [720, 420]) {
        await page.setViewportSize({ width, height: 900 });
        expect.soft(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), `horizontal overflow at ${width}px`).toBeLessThanOrEqual(0);
      }
    });
  }

test.describe('[a11y]', () => {
  test('[a11y] skip link is the first stop, visibly focused, and moves focus to main', async ({ page, target }) => {
    await openView(page, { target, route: 'desk', seed: false, clock: 'fixed' });
    await page.keyboard.press('Tab');
    const skip = page.getByRole('link', { name: 'Skip to content' });
    await expect(skip).toBeFocused();
    await expect(skip).toBeInViewport();
    await page.keyboard.press('Enter');
    await expect(page.locator('#main')).toBeFocused();
  });

  for (const theme of THEMES)
    test(`[a11y][${theme}] the first 40 tab stops has a visible focus indicator`, async ({ page, target }) => {
      await openView(page, { target, route: 'desk', view: { theme }, seed: false, clock: 'fixed' });
      for (let i = 0, stops = 0; i < 80 && stops < 40; i++) {
        await page.keyboard.press('Tab');
        const f = await page.evaluate(() => {
          const el = document.activeElement as HTMLElement;
          if (el === document.body) return { what: 'body', ok: true, body: true };
          const s = getComputedStyle(el);
          return { what: el.tagName + ' ' + (el.textContent ?? '').slice(0, 30), ok: (s.outlineStyle !== 'none' && parseFloat(s.outlineWidth) > 0) || s.boxShadow !== 'none' };
        });
        if (!('body' in f)) stops++;
        expect(f.ok, f.what).toBe(true);
      }
    });

  for (const which of ['cmd', 'fab'] as const) {
    test(`[a11y] Ask traps focus, labels itself, and Escape returns focus to the ${which} opener`, async ({ page, target }) => {
      await openView(page, { target, route: 'desk', seed: false, clock: 'fixed' });
      const opener = which === 'cmd' ? page.locator('button.cmd') : page.locator('.fab');
      await opener.focus();
      await page.keyboard.press('Enter');
      await expect(dialog(page)).toBeVisible();
      await expect(dialog(page)).toHaveAccessibleName('Ask the desk');
      await expect(page.locator('#askInput')).toBeFocused();
      for (let i = 0; i < 12; i++) {
        await page.keyboard.press(i < 6 ? 'Tab' : 'Shift+Tab');
        expect(await page.evaluate(() => document.activeElement === document.body || !!document.activeElement?.closest('dialog'))).toBe(true);
      }
      await page.keyboard.press('Escape');
      await expect(dialog(page)).toBeHidden();
      await expect(opener).toBeFocused();
    });
  }

  test('[a11y] aria-current follows the route', async ({ page, target }) => {
    await openView(page, { target, route: 'desk', seed: false, clock: 'fixed' });
    await expect(page.locator('#nav [aria-current="page"]')).toHaveAttribute('href', '#desk');
    await page.locator('#nav a[href="#orders"]').click();
    await expect(page.locator('#nav [aria-current="page"]')).toHaveCount(1);
    await expect(page.locator('#nav [aria-current="page"]')).toHaveAttribute('href', '#orders');
  });

  test('[a11y] status changes are announced in a polite live region', async ({ page, target }) => {
    await openView(page, { target, route: 'room', seed: false, clock: 'fixed' });
    await expect(page.locator('[aria-live="polite"]').first()).toBeAttached();
    await page.getByRole('button', { name: /^Decline/ }).click();
    await expect(page.locator('[aria-live="polite"]', { hasText: 'Proposal declined. No order sent.' })).toBeAttached();
  });

  test('[a11y] reduced motion is honoured', async ({ page, target }) => {
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await openView(page, { target, route: 'desk', seed: false, clock: 'fixed' });
    const long = await page.evaluate(() =>
      [...document.querySelectorAll('*')].filter((el) => { const s = getComputedStyle(el); return parseFloat(s.animationDuration) > 0.05 && s.animationName !== 'none' && s.animationIterationCount !== '1'; }).map((el) => el.className).slice(0, 5),
    );
    expect(long, 'infinite or repeating animations under prefers-reduced-motion').toEqual([]);
  });
});
