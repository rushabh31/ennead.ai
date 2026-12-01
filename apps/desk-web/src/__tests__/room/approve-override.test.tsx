// @vitest-environment jsdom
/** Approve with `plan_override`, the idempotency key per digest, and the negotiation refusals (C §6). */
import { act, fireEvent, waitFor } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import type { Mock } from '../../mocks';
import { $, click, renderRoom, settled } from './helpers';
import { fixtureGrid } from './grid';

const paused = (m: Mock) => m.world!.runs.forEach((r) => (r.paused = true));
const approvals = (m: Mock) => m.calls.filter((c) => c.operation === 'approveDecision');
const gridReads = (m: Mock) => m.calls.filter((c) => c.operation === 'getPlanOptions').length;
const key = (c: { headers: Record<string, string> }) => c.headers['idempotency-key'] ?? c.headers['Idempotency-Key'];
const down = async (id: string, k: 'ArrowDown' | 'ArrowUp', n = 1) => {
  for (let i = 0; i < n; i++) await act(async () => void fireEvent.keyDown($(id), { key: k }));
};

describe('approving the negotiated plan', { timeout: 20_000 }, () => {
  test('no draft: the crew terms, no plan_override', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    await click($('.callcard .callbtn.yes'));
    await settled(mock);
    const [call] = approvals(mock);
    expect(call).toBeDefined();
    expect((call!.body as Record<string, unknown>).plan_override).toBeUndefined();
  });

  test('a draft sends the selected point, the key follows its digest, and the draft is cleared after', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    await down('#drag-t2', 'ArrowUp');
    const grid = (await (await mock.fetch(`/v1/decisions/${mock.world!.runs[0]!.decisionId}/plan-options`)).json()) as ReturnType<typeof fixtureGrid>;
    const point = grid.points.find((p) => p.stop_trigger === '49.50' && p.target2 === '51.15')!;
    await click($('.callcard .callbtn.yes'));
    await settled(mock);
    const [call] = approvals(mock);
    expect((call!.body as Record<string, unknown>).plan_override).toEqual({
      stop_trigger: '49.50',
      target2: '51.15',
      terms_digest: point.terms_digest,
    });
    expect(key(call!)).toBe('approve:' + point.terms_digest);
    expect(Object.keys(sessionStorage).filter((k) => k.startsWith('desk.planDraft:'))).toEqual([]);
  });

  test('412 PRECONDITION_FAILED shows the fresh point and refetches; a new approve uses a new key', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    await down('#drag-t2', 'ArrowUp');
    const fresh = { ...fixtureGrid().points.find((p) => p.stop_trigger === '49.50' && p.target2 === '51.15')!, planned_loss: '24.90', terms_digest: 'f'.repeat(64) };
    mock.failNext('approveDecision', 412, 'PRECONDITION_FAILED', 'The terms changed. Review them and approve again.', { current: fresh });
    const reads = gridReads(mock);
    // hold the refetch so the fresh point is visible before the new grid lands
    const release = mock.hold('getPlanOptions');
    await click($('.callcard .callbtn.yes'));
    await waitFor(() => expect($('.callcard').textContent).toContain('The terms changed. Review them and approve again.'));
    expect($('.callcard').textContent).toContain('−$24.90');
    // approving the fresh point sends its digest under a new key
    await click($('.callcard .callbtn.yes'));
    await waitFor(() => expect(approvals(mock)).toHaveLength(2));
    const [first, second] = approvals(mock);
    expect(key(first!)).toMatch(/^approve:(sha256:)?[0-9a-f]{64}$/);
    expect(key(first!)).not.toBe('approve:' + 'f'.repeat(64));
    expect(key(second!)).toBe('approve:' + 'f'.repeat(64));
    expect((second!.body as { plan_override: { terms_digest: string } }).plan_override.terms_digest).toBe('f'.repeat(64));
    release();
    await settled(mock);
    expect(gridReads(mock)).toBeGreaterThan(reads);
  });

  test('422 POLICY_REJECTED lists each violation and keeps the draft', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    await down('#drag-t2', 'ArrowUp');
    mock.failNext('approveDecision', 422, 'POLICY_REJECTED', 'This order would exceed a loss limit.', {
      gate: 'LOSS_LIMIT',
      violations: [
        { field: 'plan_override.stop_trigger', message: 'A planned loss of $26.80 is over your $25.00 per-trade limit.' },
        { field: 'plan_override.stop_trigger', message: 'Today’s losses would pass the daily limit.' },
      ],
    });
    await click($('.callcard .callbtn.yes'));
    await waitFor(() => expect(document.querySelector('.callcard .notice')).not.toBeNull());
    const notice = $('.callcard .notice');
    expect([...notice.querySelectorAll('span[style]')].map((s) => s.textContent)).toEqual([
      'A planned loss of $26.80 is over your $25.00 per-trade limit.',
      'Today’s losses would pass the daily limit.',
    ]);
    expect($('.callcard').textContent).toContain('crew proposed');
  });

  test('422 VALIDATION on the override drops the draft', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    await down('#drag-stop', 'ArrowUp');
    mock.failNext('approveDecision', 422, 'VALIDATION', 'The stop is not on the plan grid.', {
      violations: [{ field: 'plan_override.stop_trigger', message: 'not on the grid' }],
    });
    await click($('.callcard .callbtn.yes'));
    await waitFor(() => expect($('.callcard').textContent).toContain('The stop is not on the plan grid.'));
    expect($('.callcard').textContent).not.toContain('crew proposed');
  });

  test('410 EXPIRED: the expired copy, the handles removed, no requote', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    await down('#drag-stop', 'ArrowUp');
    mock.failNext('approveDecision', 410, 'EXPIRED', 'This decision expired.');
    await click($('.callcard .callbtn.yes'));
    await waitFor(() => expect($('.callcard').textContent).toContain('This decision expired. Nothing was sent.'));
    expect(document.querySelectorAll('#tv .drag')).toHaveLength(0);
    expect(mock.calls.some((c) => c.operation === 'requoteDecision')).toBe(false);
  });

  test('409 REQUOTE_REQUIRED still requotes', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    mock.failNext('approveDecision', 409, 'REQUOTE_REQUIRED', 'The terms changed.');
    await click($('.callcard .callbtn.yes'));
    await waitFor(() => expect(mock.calls.some((c) => c.operation === 'requoteDecision')).toBe(true));
  });

  test('the Idempotency-Key header is the terms: approve:crew, approve:{digest}, and a retry of the same terms reuses it', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    mock.failNext('approveDecision', 503, 'UNAVAILABLE', 'Try again.');
    mock.override('getDecision', (x: any) => ({ ...x, status: 'pending_approval' }));
    await click($('.callcard .callbtn.yes'));
    await settled(mock);
    await click($('.callcard .callbtn.yes'));
    await settled(mock);
    const [a, b] = approvals(mock);
    expect(key(a!)).toBe('approve:crew');
    expect(key(b!)).toBe('approve:crew');
  });
});
