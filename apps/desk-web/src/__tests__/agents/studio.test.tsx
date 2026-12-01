// @vitest-environment jsdom
import { describe, test } from 'vitest';
import { mainHtml, mountRoute, reference, sameMarkup } from './helpers';


/** the server keeps the daily ceiling at two decimals */
const patchDay = (s: any) => s.profiles.forEach((p: any) => (p.day = '3.00'));

describe('studio', () => {
  test.each(['light', 'dark'] as const)('matches the reference (%s)', async (theme) => {
    const ref = await reference('studio', { theme }, patchDay);
    await mountRoute('studio', { theme });
    sameMarkup(mainHtml(), ref.main());
  });
});
