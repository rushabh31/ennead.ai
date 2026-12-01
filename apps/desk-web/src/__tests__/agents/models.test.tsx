// @vitest-environment jsdom
import { describe, expect, test } from 'vitest';
import { mainHtml, mountRoute, reference, sameMarkup, settled } from './helpers';


describe('models', () => {
  test.each(['light', 'dark'] as const)('matches the reference (%s)', async (theme) => {
    const ref = await reference('models', { theme });
    const { mock } = await mountRoute('models', { theme });
    await settled(mock);
    sameMarkup(mainHtml(), ref.main());
  });
});
