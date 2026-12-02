// @vitest-environment jsdom
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { act } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import { setEnvQuiet } from '../../theme/book';
import { $, driveWorld, renderDesk } from './helpers';

const stats = () => [...document.querySelectorAll('.strip > .stat')].map((s) => [s.querySelector('.eyebrow')!.textContent, s.querySelector('b')!.textContent]);

describe('the strip', () => {
  test('five stats from the summary, the button last (v8 #4 order: stats, grow, button)', async () => {
    await renderDesk('desk', driveWorld.pending);
    expect(stats().map(([l]) => l)).toEqual(['Paper equity', 'Available', 'Reserved', 'Net after all costs', 'Loss headroom today']);
    const strip = $('.strip');
    const kids = [...strip.children];
    expect(kids.at(-1)!.matches('button.btn[data-do=newRun]')).toBe(true);
    expect(kids.at(-2)!.matches('span.grow')).toBe(true);
    expect(strip.getAttribute('aria-label')).toBe('Account at a glance');
  });

  // deviation: desk-reset-label
  test('the v8 strip has no daily-loss footer: no reset label, even when the server sends one', async () => {
    await renderDesk('desk', driveWorld.pending);
    expect($('.strip').textContent).not.toContain('resets');
    expect(document.querySelector('#main')!.textContent).not.toContain('resets 16:00 ET');
  });

  test('the sign class follows the string sign', async () => {
    await renderDesk('desk', (m) => m.override('getAccountSummary', (b) => ({ ...b, net_trade_contribution: '-3.10' })));
    expect($('.strip .stat:nth-child(4) b').className).toBe('neg');
    expect($('.strip .stat:nth-child(4) b').textContent).toBe('−$3.10');
  });

  test('zero is not negative', async () => {
    await renderDesk('desk', (m) => m.override('getAccountSummary', (b) => ({ ...b, net_trade_contribution: '0.00' })));
    expect($('.strip .stat:nth-child(4) b').className).toBe('pos');
  });

  // deviation: desk-loss-headroom
  test('no daily loss limit: headroom is "—", not $0.00', async () => {
    await renderDesk('desk', (m) => m.override('getAccountSummary', (b) => ({ ...b, daily_loss: null })));
    expect(stats()[4]).toEqual(['Loss headroom today', '—']);
  });

  // deviation: desk-market-valuation
  test('Market valuation stats only when the summary says so, before .grow', async () => {
    await renderDesk('desk', (m) =>
      m.override('getAccountSummary', (b) => ({ ...b, market_valuation: { open_lots: 2, marked_lots: 1, at_cost_lots: 1, trades_without_final_receipt: 2 } })),
    );
    expect(stats().slice(5)).toEqual([
      ['Carried at cost', '1 Market lot'],
      ['Not yet receipted', '2 Market trades'],
    ]);
    expect($('.strip .stat:last-of-type').nextElementSibling!.matches('span.grow')).toBe(true);
  });

  test('no Market valuation stats when nothing is at cost or unreceipted', async () => {
    await renderDesk('desk', (m) =>
      m.override('getAccountSummary', (b) => ({ ...b, market_valuation: { open_lots: 1, marked_lots: 1, at_cost_lots: 0, trades_without_final_receipt: 0 } })),
    );
    expect(stats()).toHaveLength(5);
  });

  test('the live book names its equity', async () => {
    await renderDesk('desk', undefined, 'live');
    expect(stats()[0]![0]).toBe('Live equity');
  });

  // R-H 9: the label and the figures come from one source (the store's book). The switch can be a frame ahead of the
  // store (BookBridge copies it in an effect); in that frame the strip must not put "Live" over paper figures.
  test('the switch running ahead of the store never labels paper figures "Live equity"', async () => {
    await renderDesk('desk', driveWorld.pending);
    const paper = stats()[0]!;
    expect(paper[0]).toBe('Paper equity');
    // the switch says live, the store (and so the summary on screen) is still the paper book
    act(() => setEnvQuiet('live'));
    expect(stats()[0]).toEqual(paper);
    act(() => setEnvQuiet('paper'));
  });

  test('the strip does not read the switch at all: its book is the store mode', () => {
    const src = readFileSync(resolve(process.cwd(), 'src/screens/desk/Strip.tsx'), 'utf8');
    expect(src).not.toMatch(/useBook\(/);
  });

  test('the Desk panel names its book from the store too (the live authority control is never a paper button)', () => {
    const src = readFileSync(resolve(process.cwd(), 'src/screens/desk/AutoPanel.tsx'), 'utf8');
    expect(src).not.toMatch(/useBook\(/);
    expect(src).toMatch(/const env = store\.mode;/);
  });

  test('no arithmetic on money in the strip', () => {
    const src = readFileSync(resolve(process.cwd(), 'src/screens/desk/Strip.tsx'), 'utf8');
    expect(src).not.toMatch(/Number\(|parseFloat|parseInt|\+\s*summary\./);
  });
});
