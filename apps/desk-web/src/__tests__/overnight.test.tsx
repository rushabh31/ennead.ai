// @vitest-environment jsdom
/**
 * Overnight execution on paper (SW2 slice N-W): an overnight run's receipt (receipt.v1 `overnight`) shows its dates
 * and sessions held as text inside existing elements: no new element, no new control. An intraday receipt (field
 * absent) is unchanged.
 */
import { describe, expect, test } from 'vitest';
import { $, act, mountRoute, settled } from './agents/helpers';
import { click, dialogHtml, driveTo } from './book/helpers';

const OVERNIGHT = { entry_date: '2026-12-01', exit_date: '2026-12-03', sessions_held: 2, exit_rule: 'time_stop' };
const wait = (ms = 30) => act(async () => void (await new Promise((d) => setTimeout(d, ms))));

async function receiptHtml(overnight?: typeof OVERNIGHT): Promise<string> {
  const { mock, view } = await mountRoute('receipts', {}, (mock) => {
    if (overnight) mock.override('getTradeReceipt', (b: any) => ({ ...b, overnight }));
    return driveTo('Closed')(mock);
  });
  await click($('[data-do=receipt][data-arg=R-1042]'));
  await settled(mock);
  await wait();
  const html = dialogHtml();
  view.unmount();
  return html;
}

/** the element tree with every text node removed: tags and attributes only */
const skeleton = (html: string) => {
  const el = document.createElement('div');
  el.innerHTML = html;
  const walk = (n: Element): string =>
    '<' + n.tagName + [...n.attributes].map((a) => ' ' + a.name + '=' + a.value).join('') + '>' + [...n.children].map(walk).join('') + '</>';
  return walk(el);
};

describe('overnight receipt', () => {
  test('an intraday receipt says nothing about sessions or dates', async () => {
    const html = await receiptHtml();
    expect(html).not.toMatch(/session/i);
    expect(html).not.toContain('2026-12-01');
  });

  test('an overnight receipt adds no element and no control', async () => {
    expect(skeleton(await receiptHtml(OVERNIGHT))).toBe(skeleton(await receiptHtml()));
  });

  test('an overnight receipt shows its dates and sessions held', async () => {
    const html = await receiptHtml(OVERNIGHT);
    expect(html).toContain('2026-12-01');
    expect(html).toContain('2026-12-03');
    expect(html).toContain('2 sessions held (2026-12-01 to 2026-12-03)');
    expect(html).toMatch(/2026-11-\d\d \d\d:\d\d ET/);
  });
});
