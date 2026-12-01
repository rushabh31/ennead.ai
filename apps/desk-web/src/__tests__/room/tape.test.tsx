// @vitest-environment jsdom
import { fireEvent } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import { ennead, type EnneadPage } from '../ennead-ref';
import { $, click, firstDiff, normalize, renderRoom } from './helpers';
import { APP_ONLY, BOTH, REF_ONLY } from './shared';

const same = (ref: EnneadPage, extra: [RegExp, string][] = []) => {
  const app = normalize($('#main').innerHTML, [...BOTH, ...APP_ONLY, ...extra]);
  const want = normalize(ref.main(), [...BOTH, ...REF_ONLY]);
  expect(firstDiff(app, want)).toBe('');
};

const nth = (root: ParentNode, selector: string, n: number) => root.querySelectorAll(selector)[n] as HTMLElement;

describe('looking back at a closed run, as the reference does', () => {
  test('phase, candle filter, transcript, steps, scrubber, hover and following', async () => {
    await renderRoom({
      prepare: (m) => {
        m.approveSeed();
        m.advance(23);
        m.world!.runs.forEach((r) => (r.paused = true));
      },
    });
    const ref = await ennead({
      route: 'room',
      patch: (s) => Object.assign(s.runs[0], { answer: 'approve', status: 'Closed', bar: 23 }),
    });
    const doc = ref.document;
    const win = ref.dom.window;
    same(ref);

    // a phase: shows the bar it starts at
    await ref.act('phase', '8');
    await click($('[data-do="phase"][data-arg="8"]'));
    same(ref);

    // "Jump to latest" returns to the newest bar
    await ref.act('tfollow');
    await click($('#tfollow'));
    same(ref);

    // a candle: filters the transcript to its minute, and clears again
    await ref.act('candle', '12');
    await click($('[data-do="candle"][data-arg="12"]'));
    same(ref);
    await ref.act('clearFilter');
    await click($('#clearFilter'));
    same(ref);

    // the scrubber
    const scrub = doc.querySelector('#scrub') as HTMLInputElement;
    scrub.value = '15';
    scrub.dispatchEvent(new win.Event('input', { bubbles: true }));
    fireEvent.change($('#scrub'), { target: { value: '15' } });
    same(ref);

    // previous and next event
    await ref.act('evStep', '-1');
    await click($('#evPrev'));
    same(ref);
    await ref.act('evStep', '1');
    await click($('#evNext'));
    same(ref);

    // open a transcript row: model, profile, tokens, cost, evidence, event id
    const rowRef = nth(doc, '#feedList .fi', 2);
    rowRef.click();
    await click(nth(document, '#feedList .fi', 2));
    same(ref);

    // hover a candle: caption, band and highlighting follow it
    const hit = doc.querySelector('[data-do="candle"][data-arg="9"]')!;
    hit.dispatchEvent(new win.Event('pointerover', { bubbles: true }));
    fireEvent.pointerOver($('[data-do="candle"][data-arg="9"]'));
    same(ref);
    // hover a transcript row
    const hot = nth(doc, '#feedList .fi', 3);
    hot.dispatchEvent(new win.Event('pointerover', { bubbles: true }));
    fireEvent.pointerOver(nth(document, '#feedList .fi', 3));
    same(ref);
    // leaving the chart clears it
    doc.querySelector('#roomLive .runhead')!.dispatchEvent(new win.Event('pointerover', { bubbles: true }));
    fireEvent.pointerOver($('.runhead'));
    same(ref);

    // the speed button cycles 1x, 2x, 4x
    await ref.act('tspeed');
    await click($('#tspeed'));
    same(ref);
    expect($('#tspeed').textContent).toBe('2×');
    ref.close();
  }, 30_000);
});
