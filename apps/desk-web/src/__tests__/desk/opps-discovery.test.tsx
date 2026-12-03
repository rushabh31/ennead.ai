// @vitest-environment jsdom
/** Real desk 6.2 rows 9, 11, 14 and 5.7: the candidate list and the new-run dialog on a real workspace. */
import { describe, expect, test } from 'vitest';
import { openNewRun } from '../../components/NewRunDialog';
import { makeReal } from '../../mocks/handlers/discovery';
import { $, act, mountRoute, settled } from '../agents/helpers';

const cells = () =>
  Object.fromEntries([...document.querySelectorAll('.opp')].map((o) => [o.querySelector('.o-inst strong')!.textContent, o.querySelector('.o-valid')!.textContent]));

function liveConnection(m: Parameters<typeof makeReal>[0] & { world?: any }, symbols: string[]) {
  m.world!.live.broker = { broker: 'Alpaca', alias: 'Main', ref: 'vault:x' };
  const paper = m.world!.bookConnection('paper');
  const id = '00000000-0000-4000-8000-000000006100';
  m.world!.connections.push({ ...paper, connection_id: id, environment: 'live' });
  m.world!.universes[id] = symbols;
}

describe('opportunities on a real workspace', () => {
  test('opps-skip-reason: a skipped discovery row shows its reason in the validity cell; an eligible one its validity', async () => {
    await mountRoute('opportunities', {}, makeReal);
    expect(cells()).toEqual({
      AAPL: 'Until 16:00 ET',
      MSFT: 'Until 16:00 ET',
      NVDA: 'Expected edge after costs not above zero',
      PLTR: 'Spread too wide',
    });
    // the paper book shows no live-symbol marks
    expect(document.querySelector('#main a.btn[href="#brokers"]')).toBeNull();
  });

  test('the demo workspace keeps its rows as they are', async () => {
    await mountRoute('opportunities');
    expect(Object.values(cells()).join('|')).not.toMatch(/Spread too wide|not above zero|live symbols/);
  });

  test('opps-empty-real: no scan yet: the empty state says when the first scan runs', async () => {
    await mountRoute('opportunities', {}, (m) => {
      makeReal(m);
      m.override('getLatestOpportunities', (b) => ({ ...b, run_id: null, display_id: null, items: [], last_evaluation_at: null, source: 'discovery' }));
    });
    expect($('#main .empty').textContent).toBe('The crew has not scanned yet. The first scan runs before the next open.');
  });

  test('the live book marks each candidate in or not in the live symbols and links to Broker connections', async () => {
    await mountRoute('opportunities', { env: 'live' }, (m) => {
      makeReal(m);
      liveConnection(m, ['AAPL', 'NVDA']);
    });
    expect(cells()).toEqual({
      AAPL: 'Until 16:00 ET · in your live symbols',
      MSFT: 'Until 16:00 ET · not in your live symbols',
      NVDA: 'Expected edge after costs not above zero · in your live symbols',
      PLTR: 'Spread too wide · not in your live symbols',
    });
    expect($('#main a.btn[href="#brokers"]').textContent).toBe('Open Broker connections');
  });
});

describe('newrun-real: new run dialog on a real workspace', () => {
  const open = async (mock: Awaited<ReturnType<typeof mountRoute>>['mock']) => {
    await act(async () => openNewRun());
    await settled(mock);
  };

  test('no price source; watched symbols first, then the rest of the universe; a Market run is sent', async () => {
    const { mock } = await mountRoute('desk', {}, (m) => {
      makeReal(m);
      m.world!.universes[m.world!.bookConnection('paper')!.connection_id] = ['AMD', 'MSFT', 'NVDA', 'AAPL'].sort();
    });
    await open(mock);
    expect(document.querySelector('#runForm [name=source]')).toBeNull();
    expect(document.querySelector('#runForm [name=fixture]')).toBeNull();
    const options = [...document.querySelectorAll<HTMLOptionElement>('#runForm [name=symbol] option')].map((o) => o.value);
    expect(options).toEqual(['AAPL', 'MSFT', 'AMD', 'NVDA']);
    await act(async () => void $<HTMLFormElement>('#runForm').requestSubmit());
    await settled(mock);
    const body = mock.calls.find((c) => c.operation === 'startRun')?.body as Record<string, unknown>;
    expect(body).toMatchObject({ run_source: 'market', symbol: 'AAPL' });
    expect(body.fixture).toBeUndefined();
  });

  test('an empty universe points at the Desk status card, not at typing symbols', async () => {
    const { mock } = await mountRoute('desk', {}, makeReal);
    await open(mock);
    expect($('#runForm .notice').textContent).toBe('No stocks to trade yet: the crew scans before the open, or add one under Always include.');
    expect($('#runForm a.btn[href="#desk"]').textContent).toBe('Open the Desk');
    expect($<HTMLButtonElement>('#runForm button[type=submit]').disabled).toBe(true);
  });

  test('the demo workspace keeps the price source', async () => {
    const { mock } = await mountRoute('desk');
    await open(mock);
    expect(document.querySelector('#runForm [name=source]')).not.toBeNull();
  });
});
