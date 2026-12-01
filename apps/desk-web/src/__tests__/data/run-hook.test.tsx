import { act, renderHook, waitFor } from '@testing-library/react';
import type { ReactNode } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { api } from '../../api/client';
import { resetRunStatus, useRun } from '../../room/useRun';
import { StoreProvider } from '../../state/store';
import { firstRun, useEnnead } from './helpers';

const wrapper = ({ children }: { children: ReactNode }) => <StoreProvider>{children}</StoreProvider>;

describe('useRun against the Ennead mock', () => {
  it('follows a run through the stream to its close, in its own book', async () => {
    resetRunStatus();
    const mock = useEnnead();
    const run = await firstRun('paper');
    const onClosed = vi.fn();
    const onStatus = vi.fn();
    const { result } = renderHook(() => useRun(run.run_id, true, 0, { onClosed, onStatus }), { wrapper });
    await waitFor(() => expect(result.current.room?.run.status).toBe('Review ready'));
    expect(result.current.room?.crew).toHaveLength(9);
    await act(async () => {
      await api.approveDecision({ decisionId: run.decision_id! }, {} as never);
      mock.advance(23);
    });
    await waitFor(() => expect(result.current.room?.run.status).toBe('Closed'));
    await waitFor(() => expect(result.current.room?.market_pnl).toBe('27.40'));
    expect(result.current.room?.events.at(-1)?.display?.title).toBe('Receipt reconciled');
    expect(onClosed).toHaveBeenCalledWith(run.run_id);
    expect(onStatus.mock.calls.map((c) => c[0])).toContain('Accepted');
  });

  it('a run of the other book is an error, not a mix', async () => {
    resetRunStatus();
    useEnnead();
    const liveRun = await firstRun('live');
    // the store is on the paper book, so the read is pinned to `paper`
    const { result } = renderHook(() => useRun(liveRun.run_id, true, 0), { wrapper });
    await waitFor(() => expect(result.current.error).toBeTruthy());
    expect(result.current.snapshot).toBeUndefined();
  });
});

describe('useRun shares one feed per run (R5-7)', () => {
  it('two components on the same run make one snapshot read and open one stream', async () => {
    resetRunStatus();
    const mock = useEnnead();
    const run = await firstRun('paper');
    const before = mock.calls.length;
    const { result } = renderHook(() => [useRun(run.run_id, true, 0), useRun(run.run_id, true, 0, { passive: true })], { wrapper });
    await waitFor(() => expect(result.current[0]!.room?.run.status).toBe('Review ready'));
    expect(result.current[1]!.room).toBe(result.current[0]!.room);
    const reads = mock.calls.slice(before).filter((c) => c.operation === 'getRunSnapshot');
    expect(reads).toHaveLength(1);
  });

  it('a snapshot the server refuses (409 for a run it cannot project yet) is reported once and not retried', async () => {
    resetRunStatus();
    const mock = useEnnead();
    const run = await firstRun('paper');
    mock.failNext('getRunSnapshot', 409, 'CONFLICT', 'Run R-1042 is a Market run: the run snapshot view needs a fixture session.');
    const { result } = renderHook(() => useRun(run.run_id, true, 0), { wrapper });
    await waitFor(() => expect(result.current.error).toContain('Market run'));
    await act(() => new Promise((done) => setTimeout(done, 600)));
    expect(mock.calls.filter((c) => c.operation === 'getRunSnapshot')).toHaveLength(1);
    expect(result.current.snapshot).toBeUndefined();
  });
});
