// @vitest-environment jsdom
/**
 * Finding edge 7 (owner decision X-1): the paper-only exploration lane. The mandate form's switch (real paper
 * workspaces only, typed confirmation to turn it on) and the "Exploration: no edge shown" label on an exploration
 * run's receipt. A winning exploration trade is never presented as edge or profit.
 * deviations: mandate-exploration-switch, exploration-label
 */
import { describe, expect, test } from 'vitest';
import { makeReal } from '../../mocks/handlers/discovery';
import { buttonByText } from '../helpers/app';
import { $, act, fireEvent, mountRoute, settled } from '../agents/helpers';
import { click, dialogHtml, driveTo } from './helpers';

const LABEL = 'Exploration: no edge shown';
const wait = (ms = 30) => act(async () => void (await new Promise((d) => setTimeout(d, ms))));

const switchOf = () =>
  [...document.querySelectorAll('#mandateForm button.switch[role=switch]')].find(
    (b) => b.closest('label')!.querySelector('span')!.textContent === LABEL,
  );

describe('mandate-exploration-switch', () => {
  test('turning it on asks for EXPLORE PAPER and sends it with setMandateExploration', async () => {
    const { mock } = await mountRoute('mandates', {}, makeReal);
    await act(async () => void fireEvent.click(buttonByText('Edit limits')));
    await settled(mock);
    const sw = switchOf()!;
    expect(sw.getAttribute('aria-checked')).toBe('false');
    expect(document.querySelector('#mandateForm input[name=exploreConfirm]')).toBeNull();
    await act(async () => void fireEvent.click(sw));
    const input = $('#mandateForm input[name=exploreConfirm]') as HTMLInputElement;
    fireEvent.change(input, { target: { value: 'EXPLORE PAPER' } });
    await act(async () => void fireEvent.submit($('#mandateForm')));
    await settled(mock);
    const sent = mock.calls.filter((c) => c.operation === 'setMandateExploration');
    expect(sent.map((c) => c.body)).toEqual([{ enabled: true, confirmation: 'EXPLORE PAPER' }]);
  });

  test('saving without touching it sends nothing; a live book and the demo workspace have no switch', async () => {
    const real = await mountRoute('mandates', {}, makeReal);
    await act(async () => void fireEvent.click(buttonByText('Edit limits')));
    await settled(real.mock);
    await act(async () => void fireEvent.submit($('#mandateForm')));
    await settled(real.mock);
    expect(real.mock.calls.filter((c) => c.operation === 'setMandateExploration')).toHaveLength(0);
    real.view.unmount();
    const live = await mountRoute('mandates', { env: 'live' }, makeReal);
    await act(async () => void fireEvent.click($('[data-do=mandate][data-arg=""]')));
    await settled(live.mock);
    expect(switchOf()).toBeUndefined();
    live.view.unmount();
    const demo = await mountRoute('mandates');
    await act(async () => void fireEvent.click(buttonByText('Edit limits')));
    await settled(demo.mock);
    expect(switchOf()).toBeUndefined();
  });
});

describe('exploration-label', () => {
  test("an exploration run's receipt carries the label; a standard one does not", async () => {
    const { mock } = await mountRoute('receipts', {}, (mock) => {
      mock.override('getTradeReceipt', (b: any) => ({ ...b, lane: 'exploration' }));
      return driveTo('Closed')(mock);
    });
    await click($('[data-do=receipt][data-arg=R-1042]'));
    await settled(mock);
    await wait();
    expect(dialogHtml()).toContain('<span class="pill warn">' + LABEL + '</span>');
  });

  test('a standard receipt has no label', async () => {
    const { mock } = await mountRoute('receipts', {}, driveTo('Closed'));
    await click($('[data-do=receipt][data-arg=R-1042]'));
    await settled(mock);
    await wait();
    expect(dialogHtml()).not.toContain(LABEL);
  });
});
