/** Fix wave batch WEB: server data in place of static data, and the existing controls wired to reads. */
import { act, fireEvent, render, waitFor } from '@testing-library/react';
import App from '../../App';
import { api } from '../../api/client';
import { createMock, type Mock } from '../../mocks';
import { $, navigate, press, renderApp, settled, useMock } from '../helpers/app';

const calls = (mock: Mock, operation: string) => mock.calls.filter((c) => c.operation === operation);
const click = async (mock: Mock, el: Element) => {
  await act(async () => void fireEvent.click(el));
  await settled(mock);
};
const activityCard = () =>
  [...document.querySelectorAll('#main section, #main .card')].find((c) => c.querySelector('h2')?.textContent === 'Agent activity')!;

describe('new desk operations', () => {
  test('are routed by the client and answered by the mock', async () => {
    const mock = useMock();
    const accountId = '00000000-0000-4000-8000-000000000002';
    const providerId = (await api.listProviders({})).items[0]!.id;
    expect(await api.disableProvider({ providerId }, { reason: 'maintenance window' })).toMatchObject({
      disabled_reason: 'maintenance window',
    });
    expect((await api.enableProvider({ providerId })).disabled_at).toBeNull();
    const revoked = await api.revokeModelProfile({ profileId: 'paper.challenger' }, { reason: 'unsafe output' });
    expect(revoked.published.status).toBe('revoked');
    await expect(api.getModelCheck({ checkId: providerId })).rejects.toMatchObject({ status: 404 });
    expect(await api.listAccountBreaks({ accountId, status: 'open' })).toEqual({ items: [] });
    await expect(
      api.setBreakDisposition({ accountId, breakId: 'b1' }, { disposition: 'acknowledged', reason: 'seen by operator' }),
    ).rejects.toMatchObject({ status: 404 });
    expect(calls(mock, 'setBreakDisposition')[0]!.headers['idempotency-key']).toBeTruthy();
  });
});


