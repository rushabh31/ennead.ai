/** Story view: empty copy, chapters, the active line, the pinned stat, the call card slot, evidence chips, a static chart. */
import { act, fireEvent, render, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { api } from '../../../api/client';
import type { RoomData } from '../../../room/data';
import { StoryView } from '../../../room/views/StoryView';
import { STORY_BLURB } from '../../../room/views/copy';
import { card, seededRoom } from './fixtures';

const chartProps: Record<string, unknown>[] = [];
vi.mock('../../../room/Chart', () => ({
  Chart: (p: Record<string, unknown>) => {
    chartProps.push(p);
    return <div className="chart-stub" data-sh={String(p.sh)} />;
  },
}));

const original = (api as Record<string, unknown>).getRunEvidence;
let d: RoomData;
beforeEach(async () => {
  chartProps.length = 0;
  d = await seededRoom('paper');
});
afterEach(() => {
  (api as Record<string, unknown>).getRunEvidence = original;
});

const steps = () => [...document.querySelectorAll<HTMLButtonElement>('.sstep')];

describe('StoryView', () => {
  test('no line yet: the empty copy', () => {
    const { container } = render(<StoryView d={{ ...d, events: [] }} known={d.rank} callCard={null} />);
    expect(container.innerHTML).toBe('<div class="empty">The story starts when the crew speaks.</div>');
  });

  test('one chapter heading and blurb per phase change, lines up to the run clock only', () => {
    const known = Math.min(d.rank, 12);
    render(<StoryView d={d} known={known} callCard={null} />);
    const shown = d.events.filter((e) => e.bar <= known);
    expect(steps()).toHaveLength(shown.length);
    const chaps = [...document.querySelectorAll('h3.chap')].map((h) => h.textContent);
    expect(chaps.length).toBeGreaterThan(0);
    expect(new Set(chaps).size).toBe(chaps.length);
    const blurb = document.querySelector('h3.chap + p.muted')!;
    expect(blurb.textContent).toBe(STORY_BLURB[chaps[0]!] ?? '');
    expect(blurb.getAttribute('style')).toContain('margin: -4px 0px 12px');
  });

  test('the first line is active; a click moves "on" and redraws the static chart and stat at that line', () => {
    render(<StoryView d={d} known={d.rank} callCard={null} />);
    expect(steps()[0]!.className).toBe('sstep on');
    expect(steps()[1]!.className).toBe('sstep ');
    const third = steps()[2]!;
    fireEvent.click(third);
    expect(third.className).toBe('sstep on');
    expect(steps()[0]!.className).toBe('sstep ');
    const bar = Number(third.dataset.sbar);
    const stat = document.querySelector('#storyStat')!.textContent!;
    expect(stat).toContain(d.label(Math.min(bar, d.bars.length - 1)) + ' ET');
    expect(stat).toContain(d.symbol + ' ' + d.bars[Math.min(bar, d.bars.length - 1)]!.close);
    expect(document.querySelector('#tv')!.getAttribute('data-hl')).toBe(third.dataset.sov);
    const lastChart = chartProps.at(-1)!;
    expect(lastChart.staticMode).toBe(true);
    expect(lastChart.sh).toBe(bar);
    expect(document.querySelector('.hit')).toBeNull();
  });

  test('focus selects a line without scrolling', () => {
    const spy = vi.fn();
    const proto = Element.prototype as unknown as { scrollIntoView?: unknown };
    const had = proto.scrollIntoView;
    proto.scrollIntoView = spy;
    render(<StoryView d={d} known={d.rank} callCard={null} />);
    fireEvent.focus(steps()[1]!);
    expect(steps()[1]!.className).toBe('sstep on');
    expect(spy).not.toHaveBeenCalled();
    fireEvent.click(steps()[2]!);
    expect(spy).toHaveBeenCalledWith(expect.objectContaining({ block: 'center' }));
    proto.scrollIntoView = had;
  });

  test('the call card slot shows only while a decision waits', () => {
    const slot = <div className="callcard-stub">call</div>;
    const { rerender } = render(<StoryView d={{ ...d, pending: false }} known={d.rank} callCard={slot} />);
    expect(document.querySelector('.callcard-stub')).toBeNull();
    rerender(<StoryView d={{ ...d, pending: true }} known={d.rank} callCard={slot} />);
    const box = document.querySelector('.callcard-stub')!.parentElement!;
    expect(box.getAttribute('style')).toBe('margin-top: 12px;');
  });

  test('"Rests on" chips come from the cards whose event_seqs include the line', async () => {
    const e0 = d.events[0]!;
    const a = card({ title: 'Snapshot pinned', event_seqs: [e0.seq] });
    const b = card({ title: 'Release verified', event_seqs: [e0.seq, 999] });
    (api as Record<string, unknown>).getRunEvidence = vi.fn(async () => ({ run_id: d.runId, as_of_bar: d.rank, cards: [a, b] }));
    render(<StoryView d={d} known={d.rank} callCard={null} />);
    await waitFor(() => expect(steps()[0]!.querySelector('.fact')?.textContent).toBe('Rests on: Snapshot pinned · Release verified'));
    await act(async () => {});
    // a line with no cited card has no chip
    const other = steps().find((s) => Number(s.dataset.sid) !== e0.id && !s.textContent!.includes('After this fill'));
    if (other) expect(other.querySelector('.fact')).toBeNull();
  });

  test('a fill line states the shares held after it from the server series', () => {
    render(<StoryView d={d} known={d.rank} callCard={null} />);
    const fill = d.events.find((e) => e.qty !== 0);
    if (!fill) return;
    const el = steps().find((s) => Number(s.dataset.sid) === fill.id)!;
    const fact = el.querySelector('.fact')!.textContent!;
    const shares = d.positionByBar[fill.bar]?.shares ?? 0;
    expect(fact.startsWith('After this fill: ' + (shares ? shares + ' shares held' : 'flat') + ' · P&L ')).toBe(true);
  });
});
