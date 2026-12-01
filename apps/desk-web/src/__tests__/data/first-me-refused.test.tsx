/**
 * The very first `GET /v1/me` of a page load answers 429 (Retry-After 5 s); everything after succeeds. Every screen must
 * recover by itself once Retry-After has passed, showing its data, and say what is happening meanwhile.
 */
import { describe, expect, it } from 'vitest';
import { names } from '../../routes';
import { pass, startApp } from '../helpers/budget';

const refuseFirstMe = (m: Parameters<NonNullable<Parameters<typeof startApp>[1]>>[0]) =>
  m.failNext('getMe', 429, 'RATE_LIMITED', 'Too many requests.', { retry_class: 'safe' });

describe('first GET /v1/me refused with 429', () => {
  it('Model routing recovers and shows the routing summary', async () => {
    const s = await startApp('models', refuseFirstMe);
    await pass(1000);
    expect(document.querySelector('#main')?.textContent).toMatch(/Too many requests/);
    await pass(12_000);
    expect(document.querySelector('section.card.sumbar[aria-label="Routing summary"]')).not.toBeNull();
    expect(document.querySelector('#main')?.textContent).not.toContain('Loading…');
    s.dispose();
  });

  it('every screen recovers', async () => {
    const stuck: string[] = [];
    for (const route of Object.keys(names)) {
      const s = await startApp(route, refuseFirstMe);
      await pass(13_000);
      const text = document.querySelector('#main')?.textContent ?? '';
      if (text.includes('Loading…') || /Too many requests/.test(text)) stuck.push(route + ': ' + text.slice(0, 160));
      s.dispose();
    }
    expect(stuck).toEqual([]);
  }, 300_000);
});
