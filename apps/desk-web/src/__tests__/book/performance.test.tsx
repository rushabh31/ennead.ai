// @vitest-environment jsdom
import { describe, expect, test } from 'vitest';
import { $, screenOf, driveTo, mainHtml, mountRoute, reference, sameMarkup } from './helpers';

/** The equity plot is the desk slice's component (and its history is server data); the rest of the screen is compared. */
const withoutPlot = (html: string) => {
  const t = document.createElement('template');
  t.innerHTML = html;
  t.content.querySelectorAll('.stack > section.card').forEach((c, i) => i === 0 && c.remove());
  return t.innerHTML;
};

// deviation: strategy-version-label (rulings §13): the app prints Event continuation v5 where the reference prints v3
const V5: [RegExp, string][] = [[/Event continuation v3/g, 'Event continuation v5']];

const closed = (s: any) => Object.assign(s.runs[0], { status: 'Closed', answer: 'approve' });

describe('performance', () => {
  test.each(['light', 'dark'] as const)('no closed trades (%s)', async (theme) => {
    const ref = await reference('performance', { theme });
    await mountRoute('performance', { theme });
    sameMarkup(withoutPlot(mainHtml()), withoutPlot(screenOf(ref.main())), V5);
  });

  test('one closed trade: KPIs and the strategy table come from server strings', async () => {
    const ref = await reference('performance', {}, closed);
    await mountRoute('performance', {}, driveTo('Closed'));
    sameMarkup(withoutPlot(mainHtml()), withoutPlot(screenOf(ref.main())), V5);
    const kpis = [...document.querySelectorAll('.kpi .v')].map((e) => e.textContent);
    expect(kpis.length).toBe(4);
  });

  test('the live book reads its own figures', async () => {
    const ref = await reference('performance', { env: 'live' });
    await mountRoute('performance', { env: 'live' });
    // deviation (R-H 13): the live book says "Closed trades" (not fixture) and drops " · simulated results"
    sameMarkup(withoutPlot(mainHtml()), withoutPlot(screenOf(ref.main())), [[' · simulated results', ''], ['Closed fixture trades', 'Closed trades'], ...V5]);
    expect($('#main .pagehead p, #main .pagehead .sub')!.textContent ?? '').not.toMatch(/fixture|simulated/);
    // the whole screen, chart included: real fills are never called fixture trades or simulated results
    expect($('#main').textContent ?? '').not.toMatch(/fixture|simulated/i);
  });

  test('the equity chart is mounted between the KPIs and the table', async () => {
    await mountRoute('performance', {}, driveTo('Closed'));
    const stack = $('#main .stack');
    expect(stack.children.length).toBe(2);
    expect(stack.children[0]!.classList.contains('card')).toBe(true);
    expect(stack.children[0]!.textContent).toContain('Account equity');
  });
});
