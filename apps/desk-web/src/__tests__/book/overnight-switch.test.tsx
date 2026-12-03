// @vitest-environment jsdom
/**
 * SW2 (owner decision 2026-12-03): the mandate form's "Hold overnight (paper only)" switch, real paper workspaces only.
 * It travels in the mandate's policy (`overnight_exposure`); a live book and the demo workspace have no switch.
 * deviations: mandate-overnight-switch
 */
import { describe, expect, test } from 'vitest';
import { makeReal } from '../../mocks/handlers/discovery';
import { buttonByText } from '../helpers/app';
import { $, act, fireEvent, mountRoute, settled } from '../agents/helpers';
import { OVERNIGHT_LABEL } from '../../screens/book/MandateForm';

const switchOf = () =>
  [...document.querySelectorAll('#mandateForm button.switch[role=switch]')].find(
    (b) => b.closest('label')!.querySelector('span')!.textContent === OVERNIGHT_LABEL,
  );

describe('mandate-overnight-switch', () => {
  test('turning it on saves policy.overnight_exposure with the edit', async () => {
    const { mock } = await mountRoute('mandates', {}, makeReal);
    await act(async () => void fireEvent.click(buttonByText('Edit limits')));
    await settled(mock);
    const sw = switchOf()!;
    expect(sw.getAttribute('aria-checked')).toBe('false');
    await act(async () => void fireEvent.click(sw));
    await act(async () => void fireEvent.submit($('#mandateForm')));
    await settled(mock);
    const sent = mock.calls.filter((c) => c.operation === 'patchMandate');
    expect(sent.map((c) => (c.body as any).policy.overnight_exposure)).toEqual([true]);
  });

  test('a live book and the demo workspace have no switch', async () => {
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
