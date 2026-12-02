// @vitest-environment jsdom
/**
 * Ennead_10 port guard: `desk()` builds the queue first and renders `autoPanel` only when it is empty. A paused
 * mandate and every unanswered run waiting for approval stay queue items; neither may be replaced by the panel.
 */
import { describe, expect, test } from 'vitest';
import { $, driveWorld, renderDesk } from './helpers';

const text = (sel: string) => document.querySelector(sel)?.textContent ?? '';

describe('queue before AutoPanel', () => {
  test('a paused mandate is a queue item and the AutoPanel does not render', async () => {
    const { mock } = await renderDesk('desk', (m) => {
      driveWorld.quiet(m);
      driveWorld.paused(m);
    });
    const name = mock.world!.mandates.find((x: any) => x.env === 'paper')!.name;
    expect(text('.qhead .eyebrow')).toBe('Needs you · 1 of 1');
    expect(text('.qhead h1')).toBe('A mandate is paused');
    expect(text('.listrow strong')).toBe(`New entries are paused on “${name}”`);
    expect(document.querySelector('section.card.clear')).toBeNull();
    expect(document.querySelector('[data-do=authToggle]')).toBeNull();
  });

  test('two runs waiting for approval are two queue items with prev/next, and no AutoPanel', async () => {
    await renderDesk('desk', (m: any) => {
      const mandate = m.world!.mandates.find((x: any) => x.env === 'paper')!;
      const r = m.world!.newRun(mandate, 'earnings-session');
      m.advance(11, r.uuid);
    });
    expect(text('.qhead .eyebrow')).toBe('Needs you · 1 of 2');
    expect(text('.qhead h1')).toBe('Approve or decline a paper order');
    expect($('.qhead [data-do=deskNav][data-arg="1"]')).toBeTruthy();
    expect(document.querySelector('section.card.clear')).toBeNull();
    expect(document.querySelector('[data-do=authToggle]')).toBeNull();
  });
});
