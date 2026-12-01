// @vitest-environment jsdom
/** A run where Target 2 fires (mock `targetFills`): the exit marker, the filled rung, the history sentence. */
import { describe, expect, test } from 'vitest';
import { createMock } from '../../mocks';
import { $, renderRoom } from './helpers';

const text = (sel: string) => [...document.querySelectorAll(sel)].map((e) => e.textContent ?? '');

describe('Target 2 filled', { timeout: 20_000 }, () => {
  // deviation: room-t2-exit-marker
  // deviation: room-t2-ladder-filled
  // deviation: room-t2-history
  test('the marker, the ladder rung and the history card', async () => {
    const mock = createMock({ engine: 'ennead', targetFills: true });
    await renderRoom({
      mock,
      prepare: (m) => {
        m.approveSeed();
        m.advance(23);
        m.world!.runs.forEach((r) => (r.paused = true));
      },
    });
    const exit = [...document.querySelectorAll<HTMLElement>('#tv .mk')].find((e) => e.textContent?.startsWith('Exit ·'));
    expect(exit?.textContent).toBe('Exit · target 2 · 15 @ 51.18');
    expect(exit?.className).toBe('mk ov k-exit mk-t1');
    expect(exit?.style.transform).toBe('translateX(-50%)');
    // the exit hides the zone labels and the STOP tag, as the mock's other exits do
    expect(text('#tv .zone span')).toEqual([]);
    expect(text('#tv .gut .tag').some((t) => t.startsWith('STOP'))).toBe(false);
    expect(text('.ladder .rung span')).toContain('Target 2 · sell 15 ✓');
    const history = [...document.querySelectorAll('.roomside section.card')].find((c) => c.querySelector('.eyebrow')?.textContent === 'Your call');
    expect(history?.textContent).toMatch(/You approved the paper order at 10:\d\d ET\. Target 2 filled at 10:22 ET\./);
    expect($('#main').textContent).not.toContain('Exit · stop hit');
  });
});
