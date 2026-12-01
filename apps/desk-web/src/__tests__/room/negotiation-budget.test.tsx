// @vitest-environment jsdom
/** The plan negotiation within the request budget: a room minute with a pending decision, drags and key bursts. */
import { act, fireEvent } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { pass, startApp, tally, total } from '../helpers/budget';

const RUNNING_BUDGET = 80;

afterEach(() => vi.useRealTimers());

describe('negotiation request budget', () => {
  it(`a room minute with drags and key bursts stays within ${RUNNING_BUDGET}, and the gestures add none`, async () => {
    const s = await startApp('room', undefined, { autoPace: true });
    await pass(3000);
    s.mark();
    const drag = () => document.querySelector<HTMLElement>('#drag-stop');
    expect(drag()).not.toBeNull();
    const plot = document.querySelector<HTMLElement>('#tv .plot')!;
    plot.getBoundingClientRect = () => ({ top: 0, left: 0, height: 400, width: 800, bottom: 400, right: 800, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect;
    const before = s.since().length;
    for (let i = 0; i < 50; i++) {
      await act(async () => void fireEvent.pointerDown(drag()!, { pointerId: 1, clientY: 150 + (i % 5) }));
      await act(async () => void fireEvent.pointerMove(drag()!, { pointerId: 1, clientY: 160 + (i % 5) }));
      await act(async () => void fireEvent.pointerUp(drag()!, { pointerId: 1, clientY: 160 + (i % 5) }));
    }
    for (let i = 0; i < 20; i++) await act(async () => void fireEvent.keyDown(document.querySelector('#drag-t2')!, { key: i % 2 ? 'ArrowUp' : 'ArrowDown' }));
    expect(s.since().length - before).toBe(0);
    await pass(57_000);
    const counts = tally(s.since());
    s.dispose();
    expect(total(counts), JSON.stringify(counts)).toBeLessThanOrEqual(RUNNING_BUDGET);
  }, 120_000);
});
