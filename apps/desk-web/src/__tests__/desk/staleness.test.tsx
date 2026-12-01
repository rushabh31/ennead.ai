// @vitest-environment jsdom
/**
 * The queue after a change the Desk did not make (another tab, another client): discarding staged model changes
 * sends no run event and moves no watermark, so only a re-read shows it. Returning to the Desk, or to the window,
 * must re-read what needs the person; it must never show a cached "Model changes are staged".
 */
import { act } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import { driveWorld, Harness, renderDesk, settled } from './helpers';

const discardAll = (m: Parameters<typeof settled>[0]) => m.world!.profiles.forEach((p: any) => (p.draft = null));
const attentionReads = (m: Parameters<typeof settled>[0]) => m.calls.filter((c) => c.operation === 'getAttention').length;
const main = () => document.querySelector('#main')!.textContent ?? '';

describe('what needs you is re-read, not served from a cached read', () => {
  test('leaving the Desk and coming back after an outside discard: no staged item', async () => {
    const { mock, view } = await renderDesk('desk', driveWorld.staged2);
    expect(main()).toContain('2 agents have a staged model change');
    discardAll(mock);
    view.rerender(<Harness route="opportunities" />);
    await settled(mock);
    view.rerender(<Harness route="desk" />);
    await settled(mock);
    expect(main()).not.toContain('Model changes are staged');
    expect(main()).toContain('Nothing needs you right now.');
  });

  test('the window coming back into focus re-reads the queue', async () => {
    const { mock } = await renderDesk('desk', driveWorld.staged2);
    const before = attentionReads(mock);
    discardAll(mock);
    await act(async () => void window.dispatchEvent(new Event('focus')));
    await settled(mock);
    expect(attentionReads(mock)).toBeGreaterThan(before);
    expect(main()).not.toContain('Model changes are staged');
  });
});
