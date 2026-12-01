/** R5-2: the Agent Room on a Market run before its first one-minute bar has nothing to chart, and says so. */
import { createMock } from '../../mocks';
import { renderApp, settled } from '../helpers/app';
import { waitFor } from '@testing-library/react';

test('a Market run with no bar yet shows a notice instead of the chart, without crashing', async () => {
  const mock = createMock({ engine: 'ennead' });
  const m = mock.world!.mandates.find((x) => x.env === 'paper')!;
  mock.world!.newRun(m, '', { symbol: 'KITE' });
  mock.override('getRunSnapshot', (b) => (b.run.run_source === 'market' ? { ...b, bars: [], pnl_by_bar: [], spend_by_bar: [], quote_by_bar: [], position_by_bar: [], plan_by_bar: [] } : b));
  await renderApp('room', mock);
  await settled(mock);
  await waitFor(() => expect(document.querySelector('#main')!.textContent).toContain('Waiting for the first one-minute bar of KITE.'));
  expect(document.querySelector('#roomLive')).toBeNull();
  expect(document.querySelector('select[name="activeRun"]')!.textContent).toContain('R-1043');
});
