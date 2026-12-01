import { expect, test } from 'vitest';
import { ennead, toLiveBook } from './ennead-ref';

test('the reference renders a route and a patched state', async () => {
  const desk = await ennead();
  expect(desk.main()).toContain('aria-label="Account at a glance"');
  expect(desk.main()).toContain('Needs you · 1 of');
  desk.close();

  const live = await ennead({ route: 'guard', patch: toLiveBook });
  expect(live.document.body.classList.contains('is-live')).toBe(true);
  expect(live.main()).toContain('Live trading is locked');
  expect(live.main()).toContain('Safety <em>controls</em>');
  live.close();
});

test('the reference opens dialogs through data-do actions', async () => {
  const page = await ennead({ route: 'mandates' });
  await page.act('mandate', '');
  expect(page.dialog().title).toBe('Create mandate');
  page.close();
});
