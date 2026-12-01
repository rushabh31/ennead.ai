/**
 * Broker connections shows the workspace tiles in both books; in the live book the market symbols editor reads and
 * writes the LIVE account's own Alpaca connection (GET /v1/connections?environment=live), never the paper one.
 */
import { describe, expect, test } from 'vitest';
import { $, act, fireEvent, settled } from './helpers';
import { mountRoute } from './helpers';
import { buttonByText } from '../helpers/app';

const tiles = () => [...document.querySelectorAll('#main .tiles section h2')].map((h) => h.textContent);

async function openAlpaca(mock: Awaited<ReturnType<typeof mountRoute>>['mock']) {
  const alpaca = [...document.querySelectorAll('#main .tiles section')].find((s) => s.querySelector('h2')?.textContent === 'Alpaca')!;
  await act(async () => void fireEvent.click(buttonByText('Configure integration', alpaca)));
  await settled(mock);
}

describe('market symbols per book', () => {
  test('the live book: workspace tiles, and the symbols editor works on the live Alpaca connection', async () => {
    const { mock } = await mountRoute('brokers', { env: 'live' }, (m) => {
      // live-access step 1 chose Alpaca: the live account has its own Alpaca connection
      m.world!.live.broker = { broker: 'Alpaca', alias: 'Main', ref: 'vault:x' };
      const paper = m.world!.bookConnection('paper');
      m.world!.connections.push({ ...paper, connection_id: '00000000-0000-4000-8000-000000006100', environment: 'live' });
    });
    expect(tiles()).toEqual(['Local simulator', 'Alpaca', 'Robinhood MCP']);
    const liveId = mock.world!.bookConnection('live')!.connection_id;
    const paperId = mock.world!.bookConnection('paper')!.connection_id;
    await openAlpaca(mock);
    const reads = mock.calls.filter((c) => c.operation === 'getMarketUniverse').map((c) => c.url);
    expect(reads.at(-1)).toContain(liveId);
    fireEvent.change($('#universeForm [name="symbols"]'), { target: { value: 'AAPL, MSFT' } });
    await act(async () => void fireEvent.submit($('#universeForm')));
    await settled(mock);
    const writes = mock.calls.filter((c) => c.operation === 'putMarketUniverse').map((c) => c.url);
    expect(writes).toHaveLength(1);
    expect(writes[0]).toContain(liveId);
    expect(writes[0]).not.toContain(paperId);
    expect(mock.world!.universeOf(liveId)).toEqual(['AAPL', 'MSFT']);
    expect(mock.world!.universeOf(paperId)).not.toEqual(['AAPL', 'MSFT']);
  });

  test('the live book before step 1 says there is no live Alpaca connection yet', async () => {
    const { mock } = await mountRoute('brokers', { env: 'live' });
    await openAlpaca(mock);
    expect(document.querySelector('#universeForm')).toBeNull();
    expect(document.querySelector('#dialog')?.textContent).toContain('The live book has no Alpaca connection yet');
  });

  test('the paper book edits the paper connection', async () => {
    const { mock } = await mountRoute('brokers');
    await openAlpaca(mock);
    const paperId = mock.world!.bookConnection('paper')!.connection_id;
    expect(mock.calls.filter((c) => c.operation === 'getMarketUniverse').at(-1)?.url).toContain(paperId);
  });
});
