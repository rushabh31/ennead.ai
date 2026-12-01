// @vitest-environment jsdom
import { act, fireEvent, waitFor } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import { $, canon, driveWorld, ennead, mainHtml, referenceState, renderDesk, sameMarkup, settled, toLiveBook } from './helpers';

const press = async (mock: Parameters<typeof settled>[0], el: Element) => {
  await act(async () => void fireEvent.click(el));
  await settled(mock);
};
const tab = (name: string) => [...document.querySelectorAll<HTMLElement>('.tabs .tab')].find((b) => b.getAttribute('data-arg') === name)!;
const dialogHtml = () => $('#dialogBody').innerHTML;

describe('opportunities', () => {
  test('the same markup as the reference, in every filter', async () => {
    const { mock } = await renderDesk('opportunities');
    const ref = await ennead({ route: 'opportunities' });
    // the one data difference: the server phrases the next trigger as a label (see the slice report)
    const normal = (h: string) => h.replace(/Last evaluation 10:08 ET · next trigger[^<]*/, 'Last evaluation 10:08 ET · next trigger');
    sameMarkup(normal(mainHtml()), normal(ref.main()));
    for (const k of ['Eligible', 'Skipped', 'Watchlist', 'All']) {
      await press(mock, tab(k));
      await ref.act('opfilter', k);
      sameMarkup(normal(mainHtml()), normal(ref.main()));
    }
  });

  test('the tab filters keep their state and show the empty message', async () => {
    const { mock } = await renderDesk('opportunities');
    await press(mock, tab('Watchlist'));
    expect(tab('Watchlist').getAttribute('aria-pressed')).toBe('true');
    expect(tab('All').getAttribute('aria-pressed')).toBe('false');
    expect($('.empty').textContent).toBe('No instruments in this view. Open a candidate and add it to your watchlist.');
    await press(mock, tab('Eligible'));
    expect([...document.querySelectorAll('.opp .o-inst strong')].map((e) => e.textContent)).toEqual(['KITE', 'ORLN']);
    expect(tab('Skipped').textContent).toBe('Skipped (no-trade)');
  });

  test('dark theme and live book', async () => {
    await renderDesk('opportunities', undefined, 'live');
    const ref = await ennead({ route: 'opportunities', patch: toLiveBook });
    const normal = (h: string) => h.replace(/ · next trigger[^<]*/, '');
    sameMarkup(normal(mainHtml()), normal(ref.main()));
  });

  test('the candidate dialog: same body, then the watchlist round trip', async () => {
    const { mock } = await renderDesk('opportunities');
    const ref = await ennead({ route: 'opportunities' });
    await press(mock, document.querySelector('[data-do=candidate][data-arg=KITE]')!);
    await ref.act('candidate', 'KITE');
    expect($('#dialogTitle').textContent).toBe(ref.dialog().title);
    await waitFor(() => expect(dialogHtml()).toContain('Open live trade view'));
    sameMarkup(dialogHtml(), ref.dialog().html);

    // add to the watchlist: the preferences are saved whole, the label flips, the tab lists it
    await press(mock, document.querySelector('#dialogBody [data-do=watch]')!);
    const put = mock.calls.filter((c) => c.operation === 'putPreferences').at(-1)!;
    expect((put.body as { watchlist: string[] }).watchlist).toEqual(['KITE']);
    expect(Object.keys(put.body as object)).toContain('timezone');
    await waitFor(() => expect($('#dialogBody [data-do=watch]').textContent).toBe('Remove from watchlist'));
    await ref.act('watch', 'KITE');
    sameMarkup(dialogHtml(), ref.dialog().html);

    await press(mock, $('[data-do=close]'));
    await press(mock, tab('Watchlist'));
    expect([...document.querySelectorAll('.opp .o-inst strong')].map((e) => e.textContent)).toEqual(['KITE']);

    // and back out
    await press(mock, document.querySelector('[data-do=candidate][data-arg=KITE]')!);
    await press(mock, document.querySelector('#dialogBody [data-do=watch]')!);
    expect((mock.calls.filter((c) => c.operation === 'putPreferences').at(-1)!.body as { watchlist: string[] }).watchlist).toEqual([]);
  });

  test('a skipped candidate has no live trade button, no alternatives and shows "Unavailable"', async () => {
    const { mock } = await renderDesk('opportunities');
    const ref = await ennead({ route: 'opportunities' });
    await press(mock, document.querySelector('[data-do=candidate][data-arg=MRDN]')!);
    await ref.act('candidate', 'MRDN');
    sameMarkup(dialogHtml(), ref.dialog().html);
    expect(dialogHtml()).not.toContain('Open live trade view');
    expect(dialogHtml()).toContain('Unavailable');
    expect(dialogHtml()).toContain('Excluded');
  });

  test('Open live trade view selects the run and shows the room', async () => {
    const { mock } = await renderDesk('opportunities');
    await press(mock, document.querySelector('[data-do=candidate][data-arg=KITE]')!);
    const open = await waitFor(() => $('#dialogBody [data-do=openRun]'));
    expect(open.getAttribute('data-arg')).toBe('R-1042');
    await press(mock, open);
    expect(location.hash).toBe('#room');
    expect(document.querySelector('#dialog')!.hasAttribute('open')).toBe(false);
  });

  test('the ranked card follows the server order and the score bar geometry', async () => {
    await renderDesk('opportunities', driveWorld.pending);
    const rows = [...document.querySelectorAll('.opp')];
    expect(rows).toHaveLength(4);
    const bar = (i: number) => rows[i]!.querySelector<HTMLElement>('.scorebar i')!.style;
    expect([bar(0).left, bar(0).width, bar(0).background]).toEqual(['20%', '72%', 'var(--green)']);
    expect([bar(2).left, bar(2).width, bar(2).background]).toEqual(['12%', '8%', 'var(--red)']);
    expect(rows[3]!.querySelector('.o-score .lab')!.textContent).toBe('Score · excluded');
    expect(canon(rows[3]!.querySelector('.o-n1')!.outerHTML)).toContain('—');
  });

  test('desk radar: top three compact rows, the shorter subtitle; rank, instrument and pill are direct children (v8 #10)', async () => {
    const { mock } = await renderDesk('desk', driveWorld.pending);
    const radar = [...document.querySelectorAll('.panels .card')].find((c) => c.querySelector('h2')?.textContent === 'Opportunity radar')!;
    expect(radar.querySelector('.cardhead small')!.textContent).toBe('Ranked by risk-adjusted score');
    expect(radar.querySelector('a.btn.ghost')!.getAttribute('href')).toBe('#opportunities');
    const rows = [...radar.querySelectorAll('.opp.c')];
    expect(rows).toHaveLength(3);
    for (const r of rows) {
      expect(r.querySelector(':scope > .rank')).not.toBeNull();
      expect(r.querySelector(':scope > .o-inst')).not.toBeNull();
      expect(r.querySelector(':scope > .pill')).not.toBeNull();
    }
    await press(mock, radar.querySelector('[data-do=candidate][data-arg=ORLN]')!);
    expect($('#dialogTitle').textContent).toBe('ORLN · Orlin Networks');
    await waitFor(() => expect($('#dialogBody').textContent).toContain('Other strategies on this instrument'));
  });
});
