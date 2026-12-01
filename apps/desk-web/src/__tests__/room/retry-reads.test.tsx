// @vitest-environment jsdom
/** One-off reads recover from a first 429 (F1): the approve outcome probe, the live review's terms, the receipt. */
import { act, fireEvent, waitFor } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import { showReceipt } from '../../components/ReceiptDialog';
import type { Mock } from '../../mocks';
import { $, click, renderRoom } from './helpers';

const paused = (m: Mock) => m.world!.runs.forEach((r) => (r.paused = true));
const count = (m: Mock, op: string) => m.calls.filter((c) => c.operation === op).length;

describe('a first 429, then recovery', { timeout: 30_000 }, () => {
  test('the approve outcome probe (getDecision) after a lost response', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    mock.loseResponse('approveDecision', 503);
    mock.failNext('getDecision', 429, 'RATE_LIMITED', 'Too many requests.');
    await click($('.callcard .callbtn.yes'));
    await waitFor(() => expect(count(mock, 'getDecision')).toBeGreaterThanOrEqual(2), { timeout: 12_000 });
    await waitFor(() => expect(document.querySelector('.callcard')).toBeNull(), { timeout: 5000 });
    expect($('.roomside').textContent).toContain('You approved the paper order');
  });

  test('the live review dialog’s terms (getRunSnapshot)', async () => {
    await renderRoom({
      env: 'live',
      prepare: (m) => {
        paused(m);
        m.override('getRunSnapshot', (s: any) => (s.decision ? { ...s, decision: { ...s.decision, gate_message: null } } : s));
        m.override('getPlanOptions', (g: any) => {
          const open = (p: any) => {
            const issues = p.issues.filter((i: any) => i.code !== 'GATE');
            return { ...p, issues, blocking: issues.some((i: any) => i.blocking) };
          };
          return { ...g, crew: open(g.crew), points: g.points.map(open) };
        });
      },
    }).then(({ mock }) => mock.failNext('getRunSnapshot', 429, 'RATE_LIMITED', 'Too many requests.'));
    await act(async () => void fireEvent.click($('[data-do="approveReview"]')));
    await waitFor(() => expect(document.querySelector('#liveApprove')).not.toBeNull(), { timeout: 12_000 });
    expect(document.body.textContent).toContain('Worst permitted entry');
  });

  test('the receipt (getRunReceipt)', async () => {
    const { mock } = await renderRoom({
      prepare: (m) => {
        m.approveSeed();
        m.advance(23);
        paused(m);
      },
    });
    mock.failNext('getRunReceipt', 429, 'RATE_LIMITED', 'Too many requests.');
    const before = count(mock, 'getRunReceipt');
    await act(async () => showReceipt(mock.seedRunId));
    await waitFor(() => expect(count(mock, 'getRunReceipt')).toBeGreaterThanOrEqual(before + 2), { timeout: 12_000 });
    await waitFor(() => expect($('#dialog').textContent).not.toContain('Too many requests.'));
    expect($('#dialog').textContent).toMatch(/R-\d{4}/);
  });
});
