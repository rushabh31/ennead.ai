// @vitest-environment jsdom
import { describe, test } from 'vitest';
import { mainHtml, mountRoute, reference, sameMarkup } from './helpers';


describe.each(['providers', 'brokers'] as const)('%s', (route) => {
  test.each(['light', 'dark'] as const)('matches the reference (%s)', async (theme) => {
    const ref = await reference(route, { theme });
    await mountRoute(route, { theme });
    sameMarkup(mainHtml(), ref.main());
  });
});
