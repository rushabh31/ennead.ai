// @vitest-environment jsdom
import { describe, expect, test } from 'vitest';
import { driveWorld, renderDesk } from './helpers';

const watch = () => [...document.querySelectorAll('.deskq > section.card')].find((c) => c.querySelector('h2')?.textContent === 'What the crew is watching')!;

describe('what the crew is watching', () => {
  test('the run in the subtitle; a working role shows its state word, the others their last title', async () => {
    await renderDesk('desk', driveWorld.pending);
    const card = watch();
    expect(card.querySelector('.cardhead small')!.textContent).toBe('R-1042 · Review ready');
    expect(card.querySelector('.cardhead a.btn.ghost')!.getAttribute('href')).toBe('#room');
    const cells = [...card.querySelectorAll('.crewcell')];
    expect(cells.map((c) => c.querySelector('b')!.textContent)).toEqual(['Coordinator', 'News', 'Technical', 'Quant', 'Selector', 'Challenger', 'Planner', 'Monitor', 'Reviewer']);
    expect(cells[1]!.querySelector('small')!.textContent).toBe('Release verified');
    const planner = cells[6]!;
    expect(planner.classList.contains('act')).toBe(true);
    expect(planner.querySelector('small')!.textContent).toBe('Using a tool');
    expect(cells[7]!.querySelector('small')!.textContent).toBe('Queued');
  });

  // deviation: desk-next-trigger-null
  test('every candidate is a next trigger; a missing valid_until shows "—"', async () => {
    await renderDesk('desk', (m) =>
      m.override('getLatestOpportunities', (b) => ({ ...b, items: b.items.map((c: any, i: number) => (i === 1 ? { ...c, valid_until: null } : c)) })),
    );
    const rows = [...watch().querySelectorAll('.row')];
    const served = rows.length;
    expect(served).toBeGreaterThan(3);
    expect(rows[1]!.querySelector('.dim')!.textContent).toBe('—');
    expect(rows[0]!.querySelector('b')!.textContent).toBe('KITE');
  });
});
