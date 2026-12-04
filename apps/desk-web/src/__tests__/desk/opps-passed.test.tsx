// @vitest-environment jsdom
/**
 * Rust design rebuild UI1: the Opportunities screen also lists candidates the desk passed on (selection funnel rows
 * that did not qualify, missed opportunities) as the mock's `opp` row in its `Skipped` state, with the reason in the
 * validity cell (reference lines 784–798).
 */
import { act, fireEvent } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import { $, renderDesk, settled } from './helpers';

const funnel = (symbol: string, qualified: boolean, reason_code: string | null, as_of: string) => ({ symbol, qualified, reason_code, as_of, environment: 'paper', pairs: [] });
const missed = (symbol: string, code: string, at: string) => ({ symbol, code, at, environment: 'paper' });

const rows = () =>
  [...document.querySelectorAll('.opp')].map((o) => [o.querySelector('.o-inst strong')!.textContent, o.querySelector('.o-valid')!.textContent, o.querySelector('.pill')!.textContent]);

async function mount() {
  return renderDesk('opportunities', (mock) => {
    mock.override('listSelectionFunnel', () => ({
      items: [
        funnel('NOVA', false, 'ILLIQUID', '2026-11-20T15:01:00Z'),
        funnel('NOVA', false, 'SPREAD_WIDE', '2026-11-20T15:05:00Z'),
        funnel('QUIL', true, null, '2026-11-20T15:05:00Z'),
        funnel('VLTA', false, 'NO_DATA', '2026-11-20T15:05:00Z'),
      ],
      next_cursor: null,
    }));
    mock.override('listMissedOpportunities', () => ({ items: [missed('ZEPH', 'SKIPPED_PRICE', '2026-11-20T15:06:00Z')], next_cursor: null }));
  });
}

describe('passed-on candidates', () => {
  test('a funnel row that did not qualify and a missed entry are Skipped rows with their reason', async () => {
    await mount();
    // the ranked candidates first and unchanged (VLTA keeps its own row); then each passed-on symbol once, latest reason
    expect(rows()).toEqual([
      ['KITE', 'Until 10:15 ET', 'Eligible'],
      ['ORLN', 'Until 10:20 ET', 'Eligible'],
      ['VLTA', 'Next check 10:30 ET', 'Skipped'],
      ['MRDN', 'Next quote', 'Skipped'],
      ['NOVA', 'Spread too wide', 'Skipped'],
      ['ZEPH', 'The ask moved past your entry limit', 'Skipped'],
    ]);
    const nova = [...document.querySelectorAll('.opp')][4]!;
    expect(nova.querySelector('.o-score .lab')!.textContent).toBe('Score · excluded');
    expect(nova.querySelector('.o-strat')!.textContent).toBe('Best strategy—');
    expect([...nova.querySelectorAll('.numv')].map((n) => n.textContent)).toEqual(['—', '—']);
  });

  test('they follow the Skipped filter and stay out of Eligible', async () => {
    const { mock } = await mount();
    const press = async (k: string) => {
      await act(async () => void fireEvent.click(document.querySelector(`.tabs .tab[data-arg="${k}"]`)!));
      await settled(mock);
    };
    await press('Eligible');
    expect(rows().map((r) => r[0])).toEqual(['KITE', 'ORLN']);
    await press('Skipped');
    expect(rows().map((r) => r[0])).toEqual(['VLTA', 'MRDN', 'NOVA', 'ZEPH']);
    expect($('.opps')).toBeTruthy();
  });
});

describe('passed-on candidates past the first funnel page', () => {
  test('the screen follows next_cursor, so a later bar of the session still shows', async () => {
    const { mock } = await renderDesk('opportunities', (mock) => {
      mock.override('listSelectionFunnel', () => {
        const last = mock.calls.filter((c) => c.operation === 'listSelectionFunnel').at(-1)!;
        return last.url.includes('cursor=p2')
          ? { items: [funnel('NOVA', false, 'SPREAD_WIDE', '2026-11-20T15:05:00Z')], next_cursor: null }
          : { items: [funnel('NOVA', false, 'ILLIQUID', '2026-11-20T15:01:00Z')], next_cursor: 'p2' };
      });
      mock.override('listMissedOpportunities', () => ({ items: [], next_cursor: null }));
    });
    expect(mock.calls.filter((c) => c.operation === 'listSelectionFunnel').map((c) => c.url.includes('cursor=p2'))).toEqual([false, true]);
    expect(rows().find((r) => r[0] === 'NOVA')).toEqual(['NOVA', 'Spread too wide', 'Skipped']);
  });
});
