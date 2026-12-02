// @vitest-environment jsdom
import { describe, expect, test } from 'vitest';
import { $, click, mountRoute, reference, sameMarkup, settled, type Variant } from './helpers';


const dialogHtml = () => $('#dialogBody').innerHTML;
const dialogTitle = () => $('#dialogTitle').textContent;

describe('strategy card', () => {
  const variants: Variant[] = [{ theme: 'light' }, { theme: 'dark' }, { theme: 'light', env: 'live' }];
  test.each(variants.flatMap((v) => [0, 1, 2].map((i) => [v, i] as const)))('%j card %i matches the reference', async (variant, i) => {
    const ref = await reference('strategies', variant);
    await ref.act('strategy', String(i));
    const { mock } = await mountRoute('strategies', variant);
    await click($(`[data-do="strategy"][data-arg="${i}"]`));
    await settled(mock);
    // deviation strategy-version-label (rulings §13): the Target 2 strategy is @5, so card 0 reads v5 where the reference reads v3
    expect(dialogTitle()).toBe(i === 0 ? ref.dialog().title.replace('Event continuation v3', 'Event continuation v5') : ref.dialog().title);
    // deliberate addition (FIX-WEB, lead round 1): the live approval of the version, in its own form after the card
    expect(document.querySelector('#dialogBody #approvalForm')).not.toBeNull();
    // deviation strategy-score-unscored: the card of a version whose tile shows "Observed score —" has no run note
    const tile = document.querySelectorAll('.tiles section')[i];
    const unscored = [...(tile?.querySelectorAll('.row') ?? [])].some((r) => r.children[0]?.textContent === 'Observed score' && r.children[1]?.textContent === '—');
    // deviation strategies-calibrations-section: the Calibrations section after the live approval form
    expect(document.querySelector('#dialogBody section[aria-label="Calibrations"]')).not.toBeNull();
    sameMarkup(without(dialogHtml(), '#approvalForm, section[aria-label="Calibrations"]'), ref.dialog().html, { unscored });
  });
});

/** markup with the elements matching `selector` removed */
function without(html: string, selector: string): string {
  const t = document.createElement('template');
  t.innerHTML = html;
  t.content.querySelectorAll(selector).forEach((n) => n.remove());
  return t.innerHTML;
}

describe('provider form', () => {
  test('add form matches the reference', async () => {
    const ref = await reference('providers');
    await ref.act('provider', '');
    const { mock } = await mountRoute('providers');
    await click($('[data-do="provider"][data-arg=""]'));
    await settled(mock);
    expect(dialogTitle()).toBe(ref.dialog().title);
    sameMarkup(dialogHtml(), ref.dialog().html);
  });

  test('edit form matches the reference', async () => {
    const ref = await reference('providers');
    await ref.act('provider', 'p0');
    const { mock } = await mountRoute('providers');
    await click(document.querySelectorAll('[data-do="provider"]:not([data-arg=""])')[0]!);
    await settled(mock);
    expect(dialogTitle()).toBe(ref.dialog().title);
    sameMarkup(dialogHtml(), ref.dialog().html);
  });
});

describe('broker form', () => {
  test.each(['Local simulator', 'Alpaca', 'Robinhood MCP'])('%s dialog matches the reference', async (name) => {
    const ref = await reference('brokers');
    await ref.act('broker', name);
    const { mock } = await mountRoute('brokers');
    await click($(`[data-do="broker"][data-arg="${name}"]`));
    await settled(mock);
    expect(dialogTitle()).toBe(ref.dialog().title);
    // deliberate addition (FIX-WEB, R5-2): the Alpaca integration dialog also edits the market universe, in its own
    // form after the reference form; everything else is the reference dialog
    expect(!!document.querySelector('#dialogBody #universeForm')).toBe(name === 'Alpaca');
    sameMarkup(without(dialogHtml(), '#universeForm'), ref.dialog().html);
  });
});
