import { describe, expect, test } from 'vitest';
import { deskGuard, deskQueueTitles, reselect, stagedLine, toDeskItems, type AttentionItem, type DeskItem } from '../../screens/desk/queue';

const decision = (n: number): AttentionItem => ({
  kind: 'decision',
  run_id: 'run-' + n,
  display_id: 'R-' + n,
  decision_id: 'dec-' + n,
  symbol: 'KITE',
  expires_at: '2026-11-20T15:15:00Z',
  environment: 'paper',
});
const unprotected: AttentionItem = {
  kind: 'unprotected',
  run_id: 'run-9',
  display_id: 'R-9',
  symbol: 'KITE',
  held_qty: 16,
  confirmed_protective_qty: 0,
  working_qty: 24,
  working_limit_price: '50.05',
};
const att = (items: AttentionItem[]) => ({ items });

describe('toDeskItems', () => {
  test('keeps server order and gives each item a stable key', () => {
    const items = toDeskItems(
      att([
        decision(2),
        decision(1),
        unprotected,
        { kind: 'entries_paused', environment: 'paper' },
        { kind: 'mandate_paused', mandate_id: 'm1', mandate_name: 'Event-driven equities' },
        { kind: 'models_staged', staged: 2, environment: 'paper' },
      ]),
    );
    expect(items.map((i) => i.key)).toEqual(['decision:dec-2', 'decision:dec-1', 'unprotected:run-9', 'entries_paused', 'paused:m1', 'staged']);
    expect(items[2]).toMatchObject({ held: 16, confirmed: 0, working: 24, workingLimit: '50.05', displayId: 'R-9' });
    expect(items[4]).toMatchObject({ mandateId: 'm1', name: 'Event-driven equities' });
  });

  test('a zero staged count is no item', () => {
    expect(toDeskItems(att([{ kind: 'models_staged', staged: 0, environment: 'paper' }]))).toEqual([]);
  });
});

describe('deskQueueTitles', () => {
  const items = toDeskItems(
    att([decision(1), unprotected, { kind: 'entries_paused', environment: 'paper' }, { kind: 'mandate_paused', mandate_id: 'm', mandate_name: 'M' }, { kind: 'models_staged', staged: 1, environment: 'paper' }]),
  );
  test('paper', () =>
    expect(deskQueueTitles(items, 'paper')).toEqual([
      'Approve or decline a paper order',
      'Shares held without a confirmed stop',
      'A mandate is paused',
      'A mandate is paused',
      'Model changes are staged',
    ]));
  test('live', () => expect(deskQueueTitles(items, 'live')[0]).toBe('Approve or decline a live order'));
  test('the staged plural', () => {
    expect(stagedLine(1)).toBe('1 agent has a staged model change');
    expect(stagedLine(2)).toBe('2 agents have a staged model change');
  });
});

// deviation: desk-allclear-guard
describe('the all-clear guard', () => {
  const summary = { pending_approvals: 0, partial_fill_unprotected: false, watermark: 7 };
  test('never all-clear while a read is loading', () => {
    expect(deskGuard({})).toBe('loading');
    expect(deskGuard({ items: [], watermark: 7 })).toBe('loading');
    expect(deskGuard({ summary })).toBe('loading');
  });
  test('a watermark mismatch keeps loading', () => expect(deskGuard({ items: [], watermark: 6, summary })).toBe('stale'));
  test('counts that disagree with an empty queue: refresh notice', () => {
    expect(deskGuard({ items: [], watermark: 7, summary: { ...summary, pending_approvals: 1 } })).toBe('mismatch');
    expect(deskGuard({ items: [], watermark: 7, summary: { ...summary, partial_fill_unprotected: true } })).toBe('mismatch');
  });
  test('an error is never all-clear', () => expect(deskGuard({ items: [], watermark: 7, summary, error: 'down' })).toBe('error'));
  test('items always show', () => expect(deskGuard({ items: toDeskItems(att([decision(1)])) })).toBe('items'));
  test('all clear', () => expect(deskGuard({ items: [], watermark: 7, summary })).toBe('clear'));
});

describe('selection by key', () => {
  const q = (...ns: number[]): DeskItem[] => toDeskItems(att(ns.map(decision)));
  test('the selected key is followed when an item before it leaves', () =>
    expect(reselect(q(2, 3), { key: 'decision:dec-3', index: 2 })).toBe(1));
  test('when the selected item leaves, what sits at its index is selected', () =>
    expect(reselect(q(1, 3), { key: 'decision:dec-2', index: 1 })).toBe(1));
  test('an item after the selection leaving changes nothing', () =>
    expect(reselect(q(1, 2), { key: 'decision:dec-2', index: 1 })).toBe(1));
  test('clamped at the end', () => expect(reselect(q(1, 2), { key: 'decision:dec-3', index: 2 })).toBe(1));
  test('a requote selects the decision of the new run', () =>
    expect(reselect(q(1, 2, 5), { key: 'decision:dec-3', index: 0 }, 'run-5')).toBe(2));
  test('the selected key wins over a followed run', () =>
    expect(reselect(q(1, 2, 5), { key: 'decision:dec-1', index: 0 }, 'run-5')).toBe(0));
  test('empty', () => expect(reselect([], { key: null, index: 3 })).toBe(0));
});
