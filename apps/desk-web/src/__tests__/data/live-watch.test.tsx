/** R5-5: the tab re-reads live access shortly after the live authority expires. */
import { renderHook } from '@testing-library/react';
import type { ReactNode } from 'react';
import { LIVE_KEYS, useLiveWatch } from '../../state/liveWatch';
import { StoreProvider, type Store } from '../../state/store';

const wrap = (refetch: Store['refetch'], expires: string | null) =>
  function Wrapper({ children }: { children: ReactNode }) {
    return (
      <StoreProvider initial={{ refetch, liveAccess: { authority_expires_at: expires } as Store['liveAccess'] }}>{children}</StoreProvider>
    );
  };

describe('useLiveWatch', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date('2026-11-20T20:59:00Z'));
  });
  afterEach(() => vi.useRealTimers());

  test('re-reads me and liveAccess one second after the expiry, not before', () => {
    const refetch = vi.fn(() => Promise.resolve());
    renderHook(() => useLiveWatch(), { wrapper: wrap(refetch, '2026-11-20T21:00:00Z') });
    vi.advanceTimersByTime(60_000);
    expect(refetch).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1_000);
    expect(refetch).toHaveBeenCalledTimes(1);
    expect(refetch).toHaveBeenCalledWith(LIVE_KEYS);
  });

  test('no timer for a past expiry, no expiry, or one beyond setTimeout range (the poll covers those)', () => {
    const refetch = vi.fn(() => Promise.resolve());
    for (const at of ['2026-11-20T20:00:00Z', null, '2027-06-01T00:00:00Z']) {
      const { unmount } = renderHook(() => useLiveWatch(), { wrapper: wrap(refetch, at) });
      vi.advanceTimersByTime(40 * 86_400_000);
      unmount();
    }
    expect(refetch).not.toHaveBeenCalled();
  });

  test('unmounting cancels the timer', () => {
    const refetch = vi.fn(() => Promise.resolve());
    const { unmount } = renderHook(() => useLiveWatch(), { wrapper: wrap(refetch, '2026-11-20T21:00:00Z') });
    unmount();
    vi.advanceTimersByTime(120_000);
    expect(refetch).not.toHaveBeenCalled();
  });
});
