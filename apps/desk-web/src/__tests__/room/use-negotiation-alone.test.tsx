// @vitest-environment jsdom
/** The one-argument `useNegotiation(runId)` with nothing else mounted (Ask from any screen): it follows the run itself. */
import { act, render, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, test } from 'vitest';
import { api, resetClient } from '../../api/client';
import { createMock, installMock } from '../../mocks';
import { applyPlanEdit, useNegotiation, type Negotiation } from '../../room/negotiation';
import { resetUi } from '../../room/uiState';
import { StoreProvider } from '../../state/store';

let uninstall: (() => void) | undefined;
afterEach(() => uninstall?.());

describe('useNegotiation(runId) alone', { timeout: 20_000 }, () => {
  test('loads the grid, applies an edit, and clears the draft when the decision is answered', async () => {
    resetClient();
    resetUi();
    const mock = createMock({ engine: 'ennead' });
    mock.world!.runs.forEach((r) => (r.paused = true));
    uninstall = installMock(mock);
    const runId = mock.seedRunId;
    let neg: Negotiation | undefined;
    const Probe = () => {
      neg = useNegotiation(runId);
      return null;
    };
    render(
      <StoreProvider keys={[]}>
        <Probe />
      </StoreProvider>,
    );
    await waitFor(() => expect(neg?.options).not.toBeNull(), { timeout: 5000 });
    const reads = mock.calls.filter((c) => c.operation === 'getPlanOptions').length;
    expect(reads).toBeGreaterThan(0);
    let r: ReturnType<typeof applyPlanEdit> | undefined;
    act(() => void (r = applyPlanEdit(runId, 'stop', '49.60')));
    expect(r?.ok).toBe(true);
    await waitFor(() => expect(neg?.draft).toEqual({ stop: '49.60', target2: '51.10' }));
    // the decision is answered elsewhere: the run event reaches this hook's feed and the draft goes
    const decisionId = mock.world!.runs[0]!.decisionId;
    await act(async () => {
      await api.declineDecision({ decisionId }, {}, { idempotencyKey: 'k-decline' });
    });
    await waitFor(() => expect(neg?.draft).toBeNull(), { timeout: 5000 });
    expect(Object.keys(sessionStorage).filter((k) => k.startsWith('desk.planDraft:'))).toEqual([]);
  });
});
