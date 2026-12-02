// @vitest-environment jsdom
/** Real desk 6.2 rows 15 and 17: pins, excludes and the discovery switch in the Alpaca form; the live first-use advice. */
import { describe, expect, test } from 'vitest';
import { makeReal } from '../../mocks/handlers/discovery';
import { buttonByText } from '../helpers/app';
import { $, act, fireEvent, mountRoute, settled } from './helpers';

async function openAlpaca(mock: Awaited<ReturnType<typeof mountRoute>>['mock']) {
  const alpaca = [...document.querySelectorAll('#main .tiles section')].find((s) => s.querySelector('h2')?.textContent === 'Alpaca')!;
  await act(async () => void fireEvent.click(buttonByText('Configure integration', alpaca)));
  await settled(mock);
}
const labels = () => [...document.querySelectorAll('#universeForm label.field > span')].map((s) => s.textContent);
const save = async (mock: Awaited<ReturnType<typeof mountRoute>>['mock']) => {
  await act(async () => void fireEvent.submit($('#universeForm')));
  await settled(mock);
};
const puts = (mock: Awaited<ReturnType<typeof mountRoute>>['mock'], op: string) => mock.calls.filter((c) => c.operation === op);

describe('broker-discovery-fields: Alpaca form on a real workspace', () => {
  test('the live book saves the rules of the live connection, and sends no universe PUT for a rules-only change', async () => {
    const liveId = '00000000-0000-4000-8000-000000006100';
    const { mock } = await mountRoute('brokers', { env: 'live' }, (m) => {
      makeReal(m);
      m.world!.live.broker = { broker: 'Alpaca', alias: 'Main', ref: 'vault:x' };
      m.world!.connections.push({ ...m.world!.bookConnection('paper'), connection_id: liveId, environment: 'live' });
    });
    await openAlpaca(mock);
    await act(async () => void fireEvent.click($('#universeForm button.switch[role=switch]')));
    await save(mock);
    expect(puts(mock, 'putMarketUniverse')).toHaveLength(0);
    const sent = puts(mock, 'putDiscovery');
    expect(sent).toHaveLength(1);
    expect(sent[0]!.url).toContain(liveId);
    expect(sent[0]!.body).toMatchObject({ enabled: false });
  });

  test('always include, never trade and the discovery switch; each PUT only when its part changed', async () => {
    const { mock } = await mountRoute('brokers', {}, makeReal);
    await openAlpaca(mock);
    expect(labels()).toEqual(['Always include (optional)', 'Never trade', 'Let the crew find candidates', 'Data feed']);
    const sw = $('#universeForm button.switch[role=switch]');
    expect(sw.getAttribute('aria-checked')).toBe('true');

    // only the rules changed: no universe PUT, one discovery PUT carrying the whole policy
    fireEvent.change($('#universeForm [name=excludes]'), { target: { value: 'tsla, gme' } });
    await act(async () => void fireEvent.click(sw));
    await save(mock);
    expect(puts(mock, 'putMarketUniverse')).toHaveLength(0);
    const sent = puts(mock, 'putDiscovery');
    expect(sent).toHaveLength(1);
    expect(sent[0]!.body).toEqual({
      enabled: false,
      min_price: '5.00',
      min_dollar_volume: '2000000.00',
      max_spread_bp: '10',
      max_watch: 20,
      max_new_per_day: 5,
      use_screener: true,
      pins: [],
      excludes: ['GME', 'TSLA'],
    });

    // only the pins changed: one universe PUT, no discovery PUT
    fireEvent.change($('#universeForm [name=symbols]'), { target: { value: 'aapl' } });
    await save(mock);
    expect(puts(mock, 'putMarketUniverse').map((c) => c.body)).toEqual([{ symbols: ['AAPL'], feed: 'iex' }]);
    expect(puts(mock, 'putDiscovery')).toHaveLength(1);
  });

  test("always include prefills from the owner's pins only: an untouched save never re-saves the crew's rows", async () => {
    const { mock } = await mountRoute('brokers', {}, (m) => {
      makeReal(m);
      m.override('getMarketUniverse', (b) => ({ ...b, symbols: ['AAPL', 'NVDA'], pinned: ['AAPL'] }));
    });
    await openAlpaca(mock);
    expect($<HTMLInputElement>('#universeForm [name=symbols]').value).toBe('AAPL');
    await save(mock);
    expect(puts(mock, 'putMarketUniverse')).toHaveLength(0);
    // paper: no re-lock warning
    expect($('#universeForm').textContent).not.toContain('locks live access');
  });

  test('live-relock-warning: a live connection warns that saving an edit re-locks live access', async () => {
    const liveId = '00000000-0000-4000-8000-000000006100';
    const { mock } = await mountRoute('brokers', { env: 'live' }, (m) => {
      makeReal(m);
      m.world!.live.broker = { broker: 'Alpaca', alias: 'Main', ref: 'vault:x' };
      m.world!.connections.push({ ...m.world!.bookConnection('paper'), connection_id: liveId, environment: 'live' });
    });
    await openAlpaca(mock);
    const warning = 'Saving this changes your live terms and locks live access until you type GO LIVE again.';
    const notices = () => [...document.querySelectorAll('#universeForm .notice')].map((n) => n.textContent);
    expect(notices()).not.toContain(warning);
    await act(async () => void fireEvent.click($('#universeForm button.switch[role=switch]')));
    expect(notices()).toContain(warning);
  });

  test('the demo workspace keeps the Symbols field and reads no discovery policy', async () => {
    const { mock } = await mountRoute('brokers');
    await openAlpaca(mock);
    expect(labels()).toEqual(['Symbols', 'Data feed']);
    expect(puts(mock, 'getDiscovery')).toHaveLength(0);
  });
});

describe('live access on a real workspace', () => {
  test('shows the first-use advice from the live desk status', async () => {
    await mountRoute('golive', {}, makeReal);
    expect([...document.querySelectorAll('#main .notice')].map((n) => n.textContent)).toContain(
      'Recommended: supervise the first 3 live sessions in review mode. 1 of 3 so far. This is advice, not a lock.',
    );
  });

  test('golive-live-shortlist: the live limits step lists the live connection\'s shortlist rules, read-only', async () => {
    const liveId = '00000000-0000-4000-8000-000000006100';
    const { mock } = await mountRoute('golive', {}, (m) => {
      makeReal(m);
      m.world!.connections.push({ ...m.world!.bookConnection('paper'), connection_id: liveId, environment: 'live' });
      m.override('getMarketUniverse', (b) => ({ ...b, symbols: ['AAPL', 'MSFT', 'NVDA'], pinned: ['AAPL', 'MSFT'] }));
      m.override('getDiscovery', (b) => ({ ...b, policy: { ...b.policy, enabled: true, excludes: ['GME'] } }));
    });
    await settled(mock);
    const step = [...document.querySelectorAll('#main .stepper .step')][2]!;
    expect(step.querySelector('p.muted')!.textContent).toBe('Crew shortlist: on, 2 pinned, 1 excluded');
    expect(mock.calls.find((c) => c.operation === 'getDiscovery')!.url).toContain(liveId);
    expect(mock.calls.filter((c) => c.operation === 'putDiscovery' || c.operation === 'putMarketUniverse')).toHaveLength(0);
  });

  test('the demo workspace does not', async () => {
    const { mock } = await mountRoute('golive');
    expect($('#main').textContent).not.toContain('Recommended: supervise');
    expect(mock.calls.filter((c) => c.operation === 'getDeskStatus')).toHaveLength(0);
    expect(document.querySelector('#main .stepper .step p.muted')).toBeNull();
  });
});
