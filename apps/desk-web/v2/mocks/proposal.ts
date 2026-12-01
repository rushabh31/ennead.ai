/**
 * v2-only mock overlay. The shared mock's decision carries a placeholder string instead of a
 * proposal.v1 object, so the route chart has no plan to draw. This serves the real fixture
 * proposal (contracts/test-vectors/numeric.json, canonical_digest.proposal_case) for run R-1042.
 * Values are fixture data as published; nothing here is computed.
 */
import type { Mock } from '../../src/mocks';

const proposal = {
  schema_version: 1,
  run_id: '00000000-0000-4000-8000-000000001042',
  account_id: '00000000-0000-4000-8000-000000000002',
  environment: 'paper',
  mandate_id: '00000000-0000-4000-8000-000000000010',
  mandate_revision: 1,
  policy_digest: 'sha256:' + '0'.repeat(64),
  instrument_id: 'SYN:KITE',
  symbol: 'KITE',
  side: 'buy',
  order_type: 'limit',
  quantity: 40,
  limit_price: '50.05',
  stop_trigger: '49.50',
  fee_reserve: '1.00',
  cash_reservation: '2003.00',
  planned_loss: '24.80',
  stress_exit_price: '48.90',
  stress_loss: '46.60',
  expected_model_cost: '0.84',
  currency: 'USD',
  strategy_version: 'event-continuation@3',
  strategy_digest: 'sha256:' + '1'.repeat(64),
  snapshot_id: 'snapshot:earnings-session-v1:20261120T151000Z',
  snapshot_digest: 'sha256:' + '2'.repeat(64),
  score_bp: '18.00',
  runner_up: { strategy_version: 'range-breakout@2', instrument_id: 'SYN:ORLN', score_bp: '6.00' },
  evidence_refs: ['E-14@1'],
  decided_at: '2026-11-20T15:10:00Z',
  expires_at: '2026-11-20T15:11:00Z',
  exit_policy: {
    protective_stop: { trigger: '49.50', order_type: 'stop', native_required: true },
    scale_out: { trigger_close_gte: '50.75', quantity: 25 },
    trailing_exit: { after_scale_out: true, trigger_close_lte: '50.60' },
    review_after_entry_bars: 2,
    time_stop_bar: 23,
  },
  variant: 'full_team',
};

const needsProposal = (d: any) => d && typeof d === 'object' && typeof d.proposal !== 'object';
const withProposal = (d: any) => (needsProposal(d) ? { ...d, proposal: { ...proposal, run_id: d.run_id ?? proposal.run_id } } : d);

export function applyMockProposal(mock: Mock): void {
  mock.override('getRunSnapshot', (body) => (body?.decision ? { ...body, decision: withProposal(body.decision) } : body));
  mock.override('getDecision', withProposal);
}
