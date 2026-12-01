/** R5-8: after a lost approve response the desk asks the server whether the approval landed before offering a retry. */
import { normalize } from '../../room/data';
import { approve } from '../../room/decisions';
import { firstRun, snapshotOf, useEnnead } from './helpers';

describe('approve with a lost response', () => {
  for (const [label, status] of [
    ['network failure', undefined],
    ['502 from a proxy', 502],
  ] as const) {
    test(`${label}: the approval landed, so the outcome is ok and getDecision was asked`, async () => {
      const mock = useEnnead();
      const run = await firstRun('paper');
      const d = normalize(await snapshotOf(run.run_id, 'paper'));
      mock.loseResponse('approveDecision', status);
      const refetch = vi.fn();
      const out = await approve(d, refetch);
      expect(mock.calls.filter((c) => c.operation === 'getDecision')).toHaveLength(1);
      expect(out).toEqual({ ok: true });
      expect(refetch).toHaveBeenCalled();
    });
  }

  test('a 4xx is a definite answer: no getDecision, the message is shown', async () => {
    const mock = useEnnead();
    const run = await firstRun('paper');
    const d = normalize(await snapshotOf(run.run_id, 'paper'));
    mock.failNext('approveDecision', 409, 'CONFLICT', 'This proposal is no longer pending.');
    const out = await approve(d, () => {});
    expect(out).toEqual({ ok: false, message: 'This proposal is no longer pending.' });
    expect(mock.calls.filter((c) => c.operation === 'getDecision')).toHaveLength(0);
  });

  test('an unknown outcome that did not land keeps the error for a retry with the same key', async () => {
    const mock = useEnnead();
    const run = await firstRun('paper');
    const d = normalize(await snapshotOf(run.run_id, 'paper'));
    mock.failNetwork('approveDecision');
    const out = await approve(d, () => {});
    expect(out.ok).toBe(false);
    expect(mock.calls.filter((c) => c.operation === 'getDecision')).toHaveLength(1);
    const again = await approve(d, () => {});
    expect(again.ok).toBe(true);
    const keys = mock.calls.filter((c) => c.operation === 'approveDecision').map((c) => c.headers['idempotency-key']);
    expect(keys[1]).toBe(keys[0]);
  });
});
