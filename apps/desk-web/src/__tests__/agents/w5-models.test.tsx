// @vitest-environment jsdom
/** Real model ids contain "/"; a refused connection edit shows the server's words; a connection's whole model list is offered. */
import { describe, expect, test, vi } from 'vitest';
import { waitFor } from '@testing-library/react';
import { api } from '../../api/client';
import { FRESH_MS } from '../../state/reads';
import { navigate } from '../helpers/app';
import { $, act, fireEvent, mountRoute, settled } from './helpers';

const GROQ = 'openai/gpt-oss-120b';
const IN_USE =
  'Published agent profiles use this connection: news_analyst, quant_researcher. Its type, endpoint and credential method cannot change while they do (or while a run that has not ended pins them). Add a new connection, or publish those profiles on another connection first.';

const toastText = () => ($('#toast').hidden ? '' : $('#toast').textContent);
const values = (select: Element) => [...select.querySelectorAll('option')].map((o) => o.value);

describe('model ids with a slash', () => {
  test('the capabilities request percent-encodes the model id as one path segment', async () => {
    const { mock } = await mountRoute('providers');
    const provider = mock.world!.providers[0];
    provider.models.push(GROQ);
    const caps = await api.getModelCapabilities({ providerId: provider.id, model: GROQ });
    const call = mock.calls.filter((c) => c.operation === 'getModelCapabilities').at(-1)!;
    expect(call.url).toBe(`/v1/providers/${provider.id}/models/openai%2Fgpt-oss-120b/capabilities`);
    // the server reads the id back whole
    expect(caps.model).toBe(GROQ);
  });
});

describe('provider edit refused by the server', () => {
  test('a 409 keeps the dialog open and shows the server message in the existing toast', async () => {
    const { mock } = await mountRoute('providers');
    fireEvent.click(document.querySelectorAll('[data-do="provider"]:not([data-arg=""])')[0]!);
    await settled(mock);
    const kinds = () => [...new Set([...$('#dialog').querySelectorAll('*')].map((e) => e.tagName + '.' + e.className))].sort();
    const before = kinds();
    mock.failNext('updateProvider', 409, 'CONFLICT', IN_USE);
    await act(async () => {
      fireEvent.submit($('#providerForm'));
    });
    await settled(mock);
    expect(mock.calls.filter((c) => c.operation === 'updateProvider')).toHaveLength(1);
    expect(toastText()).toBe(IN_USE);
    expect(document.querySelector<HTMLDialogElement>('#dialog')!.open).toBe(true);
    // the form can be corrected and sent again
    expect($<HTMLButtonElement>('#providerForm button[type="submit"]').disabled).toBe(false);
    // no new element kinds: the message uses the toast that every refused save uses
    expect(kinds()).toEqual(before);
  });
});

describe('the model select offers the whole model list of a connection', () => {
  const grown = (m: Awaited<ReturnType<typeof mountRoute>>['mock']) => {
    // what a passed probe leaves behind: the provider's own list, appended
    m.world!.providers[0].models.push(GROQ, 'llama-3.3-70b-versatile', 'qwen/qwen3-32b');
  };

  test('model routing lists every model of every connection', async () => {
    const { mock } = await mountRoute('models', {}, grown);
    const select = $<HTMLSelectElement>('#m-0');
    for (const p of mock.world!.providers)
      for (const model of p.models) expect(values(select)).toContain(p.id + '|' + model);
    expect(values(select)).toHaveLength(mock.world!.providers.reduce((n: number, p: any) => n + p.models.length, 0));
  });

  test('agent studio lists every model of the chosen connection', async () => {
    const { mock } = await mountRoute('studio', {}, grown);
    const provider = $<HTMLSelectElement>('#profileForm [name="provider"]').value;
    const models = mock.world!.providers.find((p: any) => p.id === provider).models;
    expect(values($('#profileForm [name="model"]'))).toEqual(models);
  });

  test.each(['models', 'studio'] as const)('a list that grew after the page loaded is offered on a later visit to %s', async (route) => {
    const { mock } = await mountRoute('providers');
    await navigate(mock, route);
    const select = () => $(route === 'models' ? '#m-0' : '#profileForm [name="model"]');
    const offered = () => values(select()).map((v) => v.split('|').at(-1));
    expect(offered()).not.toContain(GROQ);
    // the research worker's probe passes later and the server appends the provider's own list
    for (const p of mock.world!.providers) p.models.push(GROQ);
    await navigate(mock, 'providers');
    // the store reuses a read for FRESH_MS; the visit after that reads the providers again
    const now = Date.now();
    const clock = vi.spyOn(Date, 'now').mockImplementation(() => now + FRESH_MS + 1_000);
    try {
      await navigate(mock, route);
      await waitFor(() => expect(offered()).toContain(GROQ));
    } finally {
      clock.mockRestore();
    }
  });
});
