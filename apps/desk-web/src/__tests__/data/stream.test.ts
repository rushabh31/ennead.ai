import { afterEach, describe, expect, it, vi } from 'vitest';
import { api, apiX } from '../../api/client';
import { openRunStream } from '../../api/sse';
import { firstRun, ids, snapshotOf, useEnnead } from './helpers';

afterEach(() => vi.useRealTimers());

describe('mock server: clock and streams', () => {
  it('the summary clock follows the newest run', async () => {
    const mock = useEnnead();
    expect((await apiX.getAccountSummary(ids.paper)).clock_now).toBe('2026-11-20T15:10:00Z');
    const run = await firstRun('paper');
    await api.approveDecision({ decisionId: run.decision_id! }, {} as never);
    mock.advance(13);
    expect((await apiX.getAccountSummary(ids.paper)).clock_now).toBe('2026-11-20T15:13:00Z');
    // the live book has its own clock and runs
    expect((await apiX.getAccountSummary(ids.live)).clock_now).toBe('2026-11-20T15:10:00Z');
  });

  it('pause, speed and manual advance of the run clock', async () => {
    const mock = useEnnead();
    const run = await firstRun('paper');
    await api.approveDecision({ decisionId: run.decision_id! }, {} as never);
    const paused = await api.controlRunClock({ runId: run.run_id }, { action: 'pause' } as never);
    expect(paused).toMatchObject({ paused: true, speed: 1, bar: 11 });
    const faster = await api.controlRunClock({ runId: run.run_id }, { action: 'speed', speed: 4 } as never);
    expect(faster.speed).toBe(4);
    const step = await api.controlRunClock({ runId: run.run_id }, { action: 'advance' } as never);
    expect(step.bar).toBe(12);
    expect(mock.world!.find(run.run_id).status).toBe('Partial fill');
  });

  it('streams trace, clock and run events, once each and in order', async () => {
    const mock = useEnnead();
    const run = await firstRun('paper');
    const seen: number[] = [];
    const statuses: string[] = [];
    const stream = openRunStream(run.run_id, 0, {
      onEvent: (e) => seen.push(e.seq),
      onClock: () => undefined,
      onRun: (r) => statuses.push(r.status),
      onConnection: () => undefined,
      onReset: () => undefined,
    }, 'paper');
    await new Promise((done) => setTimeout(done, 5));
    const first = seen.length;
    expect(first).toBeGreaterThan(5);
    await api.approveDecision({ decisionId: run.decision_id! }, {} as never);
    mock.advance(13);
    await new Promise((done) => setTimeout(done, 5));
    stream.close();
    expect(seen).toEqual(Array.from({ length: seen.length }, (_, i) => i + 1));
    expect(seen.length).toBeGreaterThan(first);
    expect(statuses).toEqual(expect.arrayContaining(['Accepted', 'Partial fill', 'Open']));
    const snap = await snapshotOf(run.run_id);
    expect(snap.last_seq).toBe(seen.at(-1));
  });

  it('autoPace advances unattended runs and holds for the approval', async () => {
    vi.useFakeTimers();
    const mock = useEnnead({ autoPace: true });
    const run = await firstRun('paper');
    await vi.advanceTimersByTimeAsync(5000);
    expect((await api.getRun({ runId: run.run_id })).status).toBe('Review ready');
    await api.approveDecision({ decisionId: run.decision_id! }, {} as never);
    await vi.advanceTimersByTimeAsync(1300 * 3);
    expect(mock.world!.find(run.run_id).bar).toBeGreaterThanOrEqual(13);
    await vi.advanceTimersByTimeAsync(1300 * 12);
    expect((await api.getRun({ runId: run.run_id })).status).toBe('Closed');
  });

  it('the default engine of the dev server (autoPace) is the Ennead one', async () => {
    const dev = useEnnead({ engine: undefined, autoPace: true });
    expect(dev.world).toBeDefined();
    expect((await apiX.getLiveAccess()).steps).toHaveLength(5);
  });
});
