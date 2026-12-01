// @vitest-environment jsdom
import { describe, expect, test } from 'vitest';
import { $, click, mainHtml, mountRoute, norm, reference, settled } from './helpers';

const shape = (html: string) => {
  const t = document.createElement('template');
  t.innerHTML = html;
  t.content.querySelectorAll('tbody').forEach((b) => (b.innerHTML = ''));
  return norm(t.innerHTML);
};

describe('activity log', () => {
  test.each(['light', 'dark'] as const)('has the reference frame (%s)', async (theme) => {
    const ref = await reference('audit', { theme });
    await mountRoute('audit', { theme });
    expect(shape(mainHtml())).toBe(shape(ref.main()));
  });

  test('rows are time, category pill and message', async () => {
    await mountRoute('audit');
    const row = document.querySelector('#main tbody tr')!;
    expect(row.querySelectorAll('td')).toHaveLength(3);
    expect(row.querySelector('td:nth-child(1) .mono.dim')).toBeTruthy();
    expect(row.querySelector('td:nth-child(2) .pill')).toBeTruthy();
    expect(document.querySelectorAll('#main tbody tr').length).toBeLessThanOrEqual(200);
  });

  test('Export JSON downloads', async () => {
    const { mock } = await mountRoute('audit');
    const urls: Blob[] = [];
    URL.createObjectURL = ((b: Blob) => (urls.push(b), 'blob:x')) as typeof URL.createObjectURL;
    URL.revokeObjectURL = () => undefined;
    await click($('#main [data-do=exportAudit]'));
    await settled(mock);
    expect(urls).toHaveLength(1);
  });
});
