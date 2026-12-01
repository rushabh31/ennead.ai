// @vitest-environment jsdom
import { act, fireEvent, waitFor } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import { $, canon, ennead, renderDesk, sameMarkup, settled } from './helpers';

/** The reference's chart and the app's, driven with the same gestures, must stay identical. */
const N = 30;
const x = (i: number) => 56 + (i * 560) / (N - 1);
const rect = { left: 0, top: 0, width: 630, height: 190, right: 630, bottom: 190, x: 0, y: 0, toJSON: () => ({}) };

const wrap = () => $('#eqwrap');
const read = () => $('#eqRead').textContent;
const chart = () => $('#eqwrap').parentElement!.parentElement!.innerHTML;

async function setup() {
  const { mock } = await renderDesk('desk');
  wrap().getBoundingClientRect = () => rect as DOMRect;
  const ref = await ennead({ route: 'desk' });
  const rw = ref.document.querySelector<HTMLElement>('#eqwrap')!;
  rw.getBoundingClientRect = () => rect as DOMRect;
  const win = ref.dom.window as unknown as typeof globalThis;
  const fire = (type: string, init: Record<string, unknown>, target: Element = rw) =>
    target.dispatchEvent(new win.MouseEvent(type, { bubbles: true, cancelable: true, ...init }));
  const key = (k: string) => rw.dispatchEvent(new win.KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true }));
  return { mock, ref, rw, fire, key };
}
const refChart = (rw: HTMLElement) => rw.parentElement!.parentElement!.innerHTML;
const hover = async (i: number) => act(async () => void fireEvent.pointerMove(wrap(), { clientX: x(i) }));
/** A hidden tooltip keeps its last content in the reference; nobody sees it, so it is not compared. */
const hiddenTip = (h: string) => h.replace(/(<div class="eqtip" hidden="")( id="eqTip")[^>]*>.*?<\/div>/, '$1$2></div>');
/** The readout line is compared separately: away from the latest day the contract gives no pairwise delta. */
const noRead = (h: string) => h.replace(/(<div aria-live="off" id="eqRead")[^>]*>.*?<\/div>/, '$1></div>');
/** The day change of the first point differs by contract (opening cash, not zero): not compared at index 0. */
const noDay = (h: string) => h.replace(/<span class="(pos|neg)">[^<]*on the day<\/span>/, '');
const match = (rw: HTMLElement, withReadout = false, withDay = true) => {
  const strip = (h: string) => (withDay ? (withReadout ? h : noRead(canon(h))) : noDay(withReadout ? canon(h) : noRead(canon(h))));
  const a = strip(chart());
  const b = strip(refChart(rw));
  sameMarkup(hiddenTip(canon(a)), hiddenTip(canon(b)));
};

describe('equity chart', () => {
  test('idle: the same markup, readout included, as the reference', async () => {
    const { rw } = await setup();
    match(rw, true);
    expect($('#eqTip').hidden).toBe(true);
    expect(read()).toMatch(/^\$[\d,]+\.\d\d ▲ \+\$[\d,.]+ \(\+[\d.]+%\) now · since Oct 22$/);
  });

  test('hover: tooltip and dot match; the readout reads the anchor arrays of the response', async () => {
    const { rw, fire } = await setup();
    for (const i of [1, 7, 12, 3]) {
      await hover(i);
      fire('pointermove', { clientX: x(i) });
      match(rw, true);
      expect($('#eqTip').hidden).toBe(false);
      expect(wrap().getAttribute('aria-valuenow')).toBe(String(i));
      expect(read()).toContain('on ' + $('#eqTip small').textContent + ' · since Oct 22');
    }
    expect($('#eqTip').querySelectorAll('small,b,span')).toHaveLength(3);
    expect($('#eqTip span').className).toMatch(/pos|neg/);
    // the latest day, hovered: the same readout as the reference (end against the first point)
    await hover(29);
    fire('pointermove', { clientX: x(29) });
    match(rw, true);
    expect(read()).toContain('on Nov 20 · since Oct 22');
    // leaving the chart clears the inspection
    await act(async () => void fireEvent.pointerLeave(wrap()));
    expect($('#eqTip').hidden).toBe(true);
    expect(read()).toContain('now · since Oct 22');
  });

  test('keyboard: arrows, Home, End, PageUp, PageDown, Escape', async () => {
    const { rw, key } = await setup();
    await act(async () => void wrap().focus());
    const press = async (k: string, expectNow: string) => {
      await act(async () => void fireEvent.keyDown(wrap(), { key: k }));
      key(k);
      match(rw, false, false);
      expect(wrap().getAttribute('aria-valuenow')).toBe(expectNow);
    };
    await press('ArrowLeft', '28');
    await press('Home', '0');
    await press('ArrowLeft', '0');
    await press('PageUp', '5');
    await press('PageDown', '0');
    await press('PageDown', '0');
    await press('End', '29');
    await press('ArrowRight', '29');
    await press('Escape', '29');
    expect($('#eqTip').hidden).toBe(true);
    expect(wrap().getAttribute('aria-valuetext')).toMatch(/^Nov 20, \$/);
  });

  test('pin a comparison point: the latest value against it comes from the server anchor response', async () => {
    const { mock, rw, fire, key } = await setup();
    await hover(10);
    fire('pointermove', { clientX: x(10) });
    await act(async () => void fireEvent.click(wrap(), { clientX: x(10) }));
    fire('click', { clientX: x(10) });
    await settled(mock);
    const asked = mock.calls.filter((c) => c.operation === 'getEquityHistory').map((c) => c.url);
    expect(asked.some((u) => u.includes('anchor=10'))).toBe(true);
    expect($('#eqAnchor').hidden).toBe(false);
    expect($('[data-do=eqClear]').textContent).toBe('Clear comparison point');
    match(rw);
    // the latest day, inspected or idle: end against the pinned point, as in the reference
    await act(async () => void fireEvent.pointerLeave(wrap()));
    await act(async () => void fireEvent.pointerMove(wrap(), { clientX: x(29) }));
    fire('pointermove', { clientX: x(29) });
    await waitFor(() => expect(read()).toContain('on Nov 20 · since Nov 01'));
    match(rw, true);
    // another day: its own value, and the latest-versus-pin figure labelled as such
    await hover(20);
    fire('pointermove', { clientX: x(20) });
    expect(read()).toMatch(/on Nov 11 · since Nov 01$/);
    match(rw, true);
    // on the pinned day itself the comparison falls back to the start of the range
    await hover(10);
    fire('pointermove', { clientX: x(10) });
    expect(read()).toContain('on Nov 01 · since Oct 22');
    match(rw, true);
    // clicking the pinned day again unpins it
    await act(async () => void fireEvent.click(wrap(), { clientX: x(10) }));
    fire('click', { clientX: x(10) });
    expect($('#eqAnchor').hidden).toBe(true);
    expect(document.querySelector('[data-do=eqClear]')).toBeNull();
    // Enter pins, the clear button unpins
    await hover(15);
    fire('pointermove', { clientX: x(15) });
    await act(async () => void fireEvent.keyDown(wrap(), { key: 'Enter' }));
    key('Enter');
    await settled(mock);
    expect($('#eqAnchor').hidden).toBe(false);
    await act(async () => void fireEvent.click($('[data-do=eqClear]')));
    expect($('#eqAnchor').hidden).toBe(true);
    expect($('#eqHint').textContent).toBe('Hover or use ← → to inspect a day. Click to pin a comparison point.');
  });

  test('the page never asks for, or computes, a delta between two other days', async () => {
    const { mock } = await setup();
    await act(async () => void wrap().focus());
    await act(async () => void fireEvent.keyDown(wrap(), { key: 'Home' }));
    await act(async () => void fireEvent.keyDown(wrap(), { key: ' ' }));
    await act(async () => void fireEvent.keyDown(wrap(), { key: 'End' }));
    await settled(mock);
    expect($('#eqAnchor').hidden).toBe(false);
    // anchor 0 is the base request: no second read for it
    const anchors = mock.calls.filter((c) => c.operation === 'getEquityHistory').map((c) => new URL(c.url, 'http://x').searchParams.get('anchor'));
    expect(new Set(anchors)).toEqual(new Set(['0']));
    expect(read()).toMatch(/▲|▼/);
  });

  test('the range buttons switch the series and drop the pinned point', async () => {
    const { mock } = await setup();
    await act(async () => void fireEvent.click(wrap(), { clientX: x(5) }));
    expect($('#eqAnchor').hidden).toBe(false);
    await act(async () => void fireEvent.click(document.querySelector('[data-do=period][data-arg="1W"]')!));
    await settled(mock);
    expect(document.querySelector('[data-do=period][data-arg="1W"]')!.getAttribute('aria-pressed')).toBe('true');
    expect(wrap().getAttribute('aria-valuemax')).toBe('6');
    expect($('#eqAnchor').hidden).toBe(true);
    await act(async () => void fireEvent.click(document.querySelector('[data-do=period][data-arg="3M"]')!));
    await settled(mock);
    expect(wrap().getAttribute('aria-valuemax')).toBe('64');
  });

  test('focus moving to the card\'s own controls keeps the inspected day (the control does not move under the pointer)', async () => {
    const { mock } = await renderDesk('desk');
    const wrap = $('#eqwrap');
    act(() => wrap.focus());
    await act(async () => void fireEvent.keyDown(wrap, { key: 'ArrowLeft' }));
    await act(async () => void fireEvent.keyDown(wrap, { key: 'Enter' }));
    await settled(mock);
    expect($('#eqTip').hidden).toBe(false);
    const clear = $('[data-do=eqClear]');
    // mousedown on "Clear comparison point" moves focus inside the card: the readout must not re-flow yet
    await act(async () => void fireEvent.blur(wrap, { relatedTarget: clear }));
    expect($('#eqTip').hidden).toBe(false);
    await act(async () => void fireEvent.click(clear));
    expect($('#eqAnchor').hidden).toBe(true);
    // leaving the card clears the inspected day
    act(() => wrap.focus());
    await act(async () => void fireEvent.blur(wrap, { relatedTarget: null }));
    expect($('#eqTip').hidden).toBe(true);
  });

  test('a touch inspects a day', async () => {
    await setup();
    await act(async () => void fireEvent.pointerDown(wrap(), { clientX: x(3), pointerType: 'touch' }));
    expect($('#eqTip').hidden).toBe(false);
    expect(wrap().getAttribute('aria-valuenow')).toBe('3');
  });

  test('accessibility: slider semantics', async () => {
    await setup();
    expect(wrap().getAttribute('role')).toBe('slider');
    expect(wrap().tabIndex).toBe(0);
    expect(wrap().getAttribute('aria-label')).toBe('Paper account equity by day. Use the arrow keys to inspect a day, Enter to pin a comparison point.');
    expect($('#eqRead').getAttribute('aria-live')).toBe('off');
  });
});
