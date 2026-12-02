import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('../App', () => ({ default: () => null }));
vi.mock('../shell/setup', () => ({ consumeSetupToken: async () => undefined }));

describe('build stamp', () => {
  beforeEach(() => {
    vi.resetModules();
    document.head.querySelectorAll('meta[name="desk-build"]').forEach((m) => m.remove());
    document.body.innerHTML = '<div id="root"></div>';
  });
  afterEach(() => vi.unstubAllGlobals());

  it('sets the desk-build meta and logs the build from the injected global', async () => {
    vi.stubGlobal('__DESK_BUILD__', { sha: 'abc1234', at: '2026-12-02T00:00:00.000Z', mock: false });
    const info = vi.spyOn(console, 'info').mockImplementation(() => undefined);
    await import('../main');
    const meta = document.querySelector<HTMLMetaElement>('meta[name="desk-build"]');
    expect(meta?.content).toBe('abc1234@2026-12-02T00:00:00.000Z');
    expect(info).toHaveBeenCalledWith('[desk] build', { sha: 'abc1234', at: '2026-12-02T00:00:00.000Z', mock: false });
    info.mockRestore();
  });

  it('adds nothing inside body', async () => {
    vi.stubGlobal('__DESK_BUILD__', { sha: 'x', at: 'y', mock: true });
    await import('../main');
    expect(document.body.querySelector('meta')).toBeNull();
  });
});
