// @vitest-environment jsdom
import { describe, expect, test } from 'vitest';
import { $, change, click, mainHtml, mountRoute, reference, sameMarkup, settled, submit, toastText } from './helpers';

/** The accepted deviations, as the report lists them. */
const DEVIATIONS: [string | RegExp, string][] = [
  ['Preferences for this browser workspace.', 'Preferences for this workspace.'],
  ['<div>This browser</div>', '<div>Local PostgreSQL</div>'],
  [/<button[^>]*data-do="reset"[^>]*>Reset workspace<\/button>/, ''],
  [/Fixture v\d+/, 'Fixture v1'],
];
const events = (html: string) => html.replace(/(<div>Workspace events<\/div><div>)\d+/, '$1N');

describe('settings: markup', () => {
  test.each(['light', 'dark'] as const)('matches the reference (%s)', async (theme) => {
    const ref = await reference('settings', { theme }, (st) => {
      st.workspace = 'Ennead workspace';
    });
    await mountRoute('settings', { theme });
    sameMarkup(events(mainHtml()), events(ref.main()), DEVIATIONS);
  });
});

describe('settings: behaviour', () => {
  test('saving sends the whole preferences including the theme and applies compact density', async () => {
    const { mock } = await mountRoute('settings', { theme: 'dark' });
    await change($('#workspaceForm [name=workspace]'), 'Desk Two');
    await change($('#workspaceForm [name=density]'), 'Compact');
    await submit($('#workspaceForm'));
    await settled(mock);
    expect(toastText()).toBe('Saved to this workspace');
    const put = mock.calls.find((c) => c.operation === 'putPreferences')!.body as Record<string, unknown>;
    expect(put).toMatchObject({ workspace_name: 'Desk Two', density: 'Compact', theme: 'dark' });
    expect(Array.isArray(put.watchlist)).toBe(true);
    expect(document.body.classList.contains('compact')).toBe(true);
  });

  test('an empty name is refused before anything is sent', async () => {
    const { mock } = await mountRoute('settings');
    await change($('#workspaceForm [name=workspace]'), '   ');
    await submit($('#workspaceForm'));
    expect(toastText()).toBe('Enter a workspace name.');
    expect(mock.calls.some((c) => c.operation === 'putPreferences')).toBe(false);
  });

  test('Workspace events is the server count of every activity row', async () => {
    const { mock } = await mountRoute('settings');
    const total = mock.world!.activity.length;
    const row = [...document.querySelectorAll('#main .row')].find((r) => r.firstElementChild?.textContent === 'Workspace events')!;
    expect(row.lastElementChild!.textContent).toBe(String(total));
  });

  test('Developer tools has no reset and links to the log', async () => {
    await mountRoute('settings');
    expect(document.body.textContent).not.toContain('Reset workspace');
    expect(document.querySelector('#main a[href="#audit"]')?.textContent).toBe('Activity log');
  });

  test('Export activity downloads the log', async () => {
    const { mock } = await mountRoute('settings');
    const urls: Blob[] = [];
    URL.createObjectURL = ((b: Blob) => (urls.push(b), 'blob:x')) as typeof URL.createObjectURL;
    URL.revokeObjectURL = () => undefined;
    await click($('#main [data-do=exportAudit]'));
    await settled(mock);
    expect(mock.calls.some((c) => c.operation === 'exportActivity')).toBe(true);
    expect(urls).toHaveLength(1);
  });
});
