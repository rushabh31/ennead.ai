// @vitest-environment jsdom
import { act, fireEvent } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import { $, driveWorld, ennead, mainHtml, referenceState, renderDesk, sameMarkup, settled, stripCallCard, toLiveBook, type DeskState } from './helpers';
import { setTheme } from '../../theme/theme';

/** v8 `#main` parity without the call card (C's tests cover it); the app has exactly one card inside `.qitem`. */
const same = (app: string, ref: string) => {
  const cards = document.querySelectorAll('#main section.callcard');
  if (document.querySelector('#main .qitem')) {
    expect(cards).toHaveLength(1);
    expect(cards[0]!.parentElement!.classList.contains('qitem')).toBe(true);
  }
  sameMarkup(stripCallCard(app), stripCallCard(ref));
};

const STATES: DeskState[] = ['pending', 'partial', 'paused', 'staged1', 'staged2', 'active', 'closed', 'quiet'];

const phone = (on: boolean) =>
  Object.defineProperty(window, 'matchMedia', {
    configurable: true,
    value: (q: string) => ({
      matches: on && /max-width:\s*760px/.test(q),
      media: q,
      onchange: null,
      addEventListener() {},
      removeEventListener() {},
      addListener() {},
      removeListener() {},
      dispatchEvent: () => false,
    }),
  });

describe('desk: the same markup as the v8 reference', () => {
  for (const state of STATES)
    test(`state: ${state}`, async () => {
      await renderDesk('desk', driveWorld[state]);
      const ref = await ennead({ route: 'desk', patch: referenceState(state) });
      same(mainHtml(), ref.main());
    });

  // deviation: desk-resume-mandate-arg (stripCallCard blanks the Resume data-arg on both sides)
  test('two items: the nav shows, prev disabled; next moves both to item 2', async () => {
    const { mock } = await renderDesk('desk', driveWorld.paused);
    const ref = await ennead({ route: 'desk', patch: referenceState('paused') });
    same(mainHtml(), ref.main());
    expect($('[data-do=deskNav][data-arg="-1"]').hasAttribute('disabled')).toBe(true);
    await act(async () => void fireEvent.click($('[data-do=deskNav][data-arg="1"]')));
    await settled(mock);
    await ref.act('deskNav', '1');
    same(mainHtml(), ref.main());
  });

  test('dark theme', async () => {
    setTheme('dark');
    await renderDesk('desk', driveWorld.pending);
    const ref = await ennead({ route: 'desk', patch: (s) => void (s.theme = 'dark') });
    same(mainHtml(), ref.main());
  });

  test('live book', async () => {
    await renderDesk('desk', undefined, 'live');
    const ref = await ennead({ route: 'desk', patch: toLiveBook });
    same(mainHtml(), ref.main());
  });

  describe('phone (max-width 760px): the same DOM', () => {
    for (const state of ['pending', 'paused', 'quiet'] as DeskState[])
      test(`state: ${state}`, async () => {
        phone(true);
        try {
          await renderDesk('desk', driveWorld[state]);
          const ref = await ennead({ route: 'desk', patch: referenceState(state) });
          same(mainHtml(), ref.main());
        } finally {
          phone(false);
        }
      });
  });
});
