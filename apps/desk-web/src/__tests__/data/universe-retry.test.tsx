/**
 * The Market-run dialog's universe read goes through the shared reads layer: a 429 (Retry-After 5 s in the mock) shows
 * the retrying notice with its countdown, and the dialog recovers by itself to the empty-universe notice and its link.
 */
import { act, fireEvent, waitFor } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { createMock } from '../../mocks';
import { $, renderApp, settled } from '../helpers/app';

describe('Market-run dialog: the universe read after a 429', () => {
  it('shows the retrying notice, then the empty-universe notice and the Broker connections link', async () => {
    const mock = createMock({ engine: 'ennead' });
    mock.failNext('getMarketUniverse', 429, 'RATE_LIMITED', 'Too many requests.', { retry_class: 'safe' });
    await renderApp('desk', mock);
    const start = [...document.querySelectorAll('[aria-label="Account at a glance"] button')].find((b) => b.textContent === 'New research run')!;
    await act(async () => void fireEvent.click(start));
    await settled(mock);
    await act(async () => void fireEvent.change($('#runForm [name="source"]'), { target: { value: 'market' } }));
    const dialog = () => document.querySelector('#dialog')?.textContent ?? '';
    await waitFor(() => expect(dialog()).toMatch(/too many requests\. Retrying in \d+ s\./), { timeout: 5_000 });
    expect(dialog()).not.toContain('Too many requests.<');
    // recovers by itself once Retry-After has passed: the universe is empty, so the dialog says so and links to it
    await waitFor(() => expect(dialog()).toContain('No symbols in the market universe yet.'), { timeout: 15_000 });
    expect(dialog()).not.toMatch(/Retrying in/);
    expect(document.querySelector('#dialog a[href="#brokers"]')?.textContent).toBe('Open Broker connections');
    expect(mock.calls.filter((c) => c.operation === 'getMarketUniverse')).toHaveLength(2);
  }, 30_000);
});
