/** ThinkCard (reference `thinkCard`) and ThoughtRow (`thoughtHTML`): who is working now, else the latest thought. */
import { fireEvent, render } from '@testing-library/react';
import { beforeEach, describe, expect, test, vi } from 'vitest';
import type { Lane, RoomData } from '../../../room/data';
import { ThinkCard, ThoughtRow } from '../../../room/views/Thought';
import { seededRoom, thought, withExtras } from './fixtures';

let d: RoomData;
beforeEach(async () => {
  d = await seededRoom('paper');
});

const lane = (role: number, segs: [number, number, Lane['segs'][number]['kind']][]): Lane => ({
  role,
  name: String(role),
  full: String(role),
  segs: segs.map(([start, end, kind]) => ({ start, end, kind })),
  done: 30,
});

const THOUGHTS = [thought(1, 1, 0, 'coord brief'), thought(2, 3, 1, 'news one'), thought(3, 5, 1, 'news two'), thought(4, 5, 2, 'tech'), thought(5, 9, 5, 'challenge')];

describe('ThinkCard', () => {
  test('nothing before the first thought', () => {
    const { container } = render(<ThinkCard d={withExtras(d, { thoughts: THOUGHTS })} sh={0} onAllAgents={() => {}} />);
    expect(container.innerHTML).toBe('');
  });

  test('busy roles (not waiting) show their latest thought: "Working right now"', () => {
    const x = withExtras({ ...d, lanes: [lane(1, [[2, 7, 'think']]), lane(2, [[4, 7, 'tool']]), lane(-2, [[5, 8, 'wait']])] }, { thoughts: THOUGHTS });
    const { container } = render(<ThinkCard d={x} sh={6} onAllAgents={() => {}} />);
    expect(container.querySelector('.cardhead h2')!.textContent).toBe('What the crew is thinking');
    expect(container.querySelector('.cardhead small')!.textContent).toBe('Working right now');
    expect([...container.querySelectorAll('.thought p')].map((p) => p.textContent)).toEqual(['news two', 'tech']);
    expect([...container.querySelectorAll('.thought b')].map((b) => b.textContent)).toEqual(['News analyst', 'Technical analyst']);
  });

  test('nobody busy: the latest thought, "Most recent"; All agents calls back', () => {
    const onAll = vi.fn();
    const x = withExtras({ ...d, lanes: [lane(1, [[2, 4, 'think']])] }, { thoughts: THOUGHTS });
    const { container } = render(<ThinkCard d={x} sh={12} onAllAgents={onAll} />);
    expect(container.querySelector('.cardhead small')!.textContent).toBe('Most recent');
    expect([...container.querySelectorAll('.thought p')].map((p) => p.textContent)).toEqual(['challenge']);
    const btn = container.querySelector<HTMLButtonElement>('.cardhead button')!;
    expect(btn.className).toBe('btn sm ghost');
    expect(btn.dataset.do).toBe('roomView');
    expect(btn.dataset.arg).toBe('team');
    expect(btn.textContent).toBe('All agents');
    fireEvent.click(btn);
    expect(onAll).toHaveBeenCalled();
  });
});

describe('ThoughtRow', () => {
  test('with and without the name; the gateway names its book; text is plain', () => {
    const t = thought(1, 11, -1, '<b>raw</b>');
    const { container, rerender } = render(<ThoughtRow d={{ ...d, live: true }} t={t} withWho />);
    expect(container.querySelector('.thought > div > b')!.textContent).toBe('Broker gateway');
    expect(container.querySelector('.dim')!.textContent).toBe(d.label(11) + ' ET');
    expect(container.querySelector('p')!.textContent).toBe('<b>raw</b>');
    expect(container.querySelector('p b')).toBeNull();
    rerender(<ThoughtRow d={d} t={t} withWho={false} />);
    expect(container.querySelector('.thought > div > b')).toBeNull();
  });
});
