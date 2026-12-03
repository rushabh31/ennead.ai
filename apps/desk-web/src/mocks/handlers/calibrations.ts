/**
 * Market calibration (`listCalibrations`, `getCalibration`, `approveCalibration`, `revokeCalibration`) on the
 * contract's shape (docs/superpowers/specs/2026-12-01-market-calibration-design.md 6.3, 6.4, 7.5). The mock keeps the
 * server's rules: status is derived (a revoke or approve event, else draft), approval needs the exact phrase, the digest
 * the person reviewed and the paper record, and every figure is a decimal string written by hand here (the browser
 * never computes one).
 */
import { Failure } from '../failure';
import { digest, uuid } from '../seed';
import type { Handler, World } from '../world';

type Cal = Record<string, any>;

interface Seed {
  n: number;
  symbol: string;
  version: string;
  paper: number;
  figures: Partial<Cal>;
}

const FIGURES: Partial<Cal> = {
  ev_net: '41.20',
  lower_bound: '12.80',
  es95: '96.40',
  stdev: '63.10',
  stress_ratio: '1.35',
  score_bp: '7.82',
  model_support: true,
  support_reasons: [],
  capacity_ok: true,
  sample_size: 84,
  trade_sessions: 31,
};

const SEEDS: Seed[] = [
  { n: 1, symbol: 'AAPL', version: 'trend-following@4', paper: 10, figures: {} },
  { n: 2, symbol: 'MSFT', version: 'trend-following@4', paper: 4, figures: {} },
  {
    n: 3,
    symbol: 'NVDA',
    version: 'range-breakout@2',
    paper: 0,
    figures: {
      ev_net: '-3.10',
      lower_bound: '-21.40',
      es95: '118.00',
      stdev: '70.20',
      stress_ratio: '1.80',
      score_bp: null,
      model_support: false,
      support_reasons: ['too_few_trades', 'too_few_sessions'],
      sample_size: 22,
      trade_sessions: 11,
    },
  },
  { n: 4, symbol: 'AAPL', version: 'event-continuation@5', paper: 7, figures: {} },
];

const hex = (n: number) => n.toString(16).padStart(8, '0');

function build(s: Seed, created: string): Cal {
  const label = 'cal-' + hex(0x3fa9c2e1 + s.n * 0x1111);
  return {
    calibration_id: uuid(8000 + s.n),
    label,
    digest: digest(0xca1b0000 + s.n),
    symbol: s.symbol,
    strategy_version_id: s.version,
    manifest_digest: digest(0xa11e0000 + s.n),
    method_version: 'calib@2',
    feed: 'iex',
    universe_size: 12,
    seed: 42,
    seed_overridden: false,
    data_from: '2026-02-02',
    data_to: '2026-11-18',
    selection_from: '2026-02-02',
    selection_to: '2026-08-31',
    evaluation_from: '2026-09-01',
    evaluation_to: '2026-11-18',
    data_digest: digest(0xda7a0000 + s.n),
    family_size: 6,
    signals: 140,
    unfilled: 9,
    selection_trades: 96,
    cost_model: {
      half_spread_bp: '4.25',
      slippage_bp: '2',
      stop_slippage_bp: '5',
      fee_per_execution: '0.10',
      half_spread_source: 'stored_iex',
      half_spread_samples: 64,
      half_spread_sessions: 14,
      half_spread_percentile: '75',
    },
    lambda: '0.50',
    reserved_capital: '2500.00',
    valid_until: '2026-11-25T21:00:00Z',
    created_at: created,
    ...FIGURES,
    ...s.figures,
    status: s.figures.model_support === false ? 'unsupported' : 'draft',
    approval: null,
    suspension: null,
    paper_trades: s.paper,
    live_trades: 0,
    paper_trades_required: 10,
    approve_phrase: 'APPROVE CALIBRATION ' + label,
  };
}

export function calibrations(w: World): Record<string, Handler> {
  const items: Cal[] = SEEDS.map((s) => build(s, w.now()));
  const find = (id: string) => {
    const c = items.find((x) => x.calibration_id === id);
    if (!c) throw new Failure(404, 'NOT_FOUND', 'No such calibration.');
    return c;
  };
  const who = () => w.base.getMe?.user?.display_name ?? 'You';
  return {
    listCalibrations: (p) => ({
      items: items
        .filter((c) => (!p.symbol || c.symbol === p.symbol) && (!p.strategy_version_id || c.strategy_version_id === p.strategy_version_id) && (!p.status || c.status === p.status))
        .map((c) => ({ ...c })),
    }),
    getCalibration: (p) => ({ ...find(p.calibrationId!) }),
    approveCalibration: (p, body) => {
      const c = find(p.calibrationId!);
      if (typeof body?.digest !== 'string' || !body.digest)
        throw new Failure(422, 'VALIDATION', 'The digest you reviewed is required.', { violations: [{ field: 'digest', message: 'required' }] });
      if (body.confirm !== c.approve_phrase)
        throw new Failure(422, 'VALIDATION', `Type ${c.approve_phrase} exactly to approve this calibration.`, { violations: [{ field: 'confirm', message: 'mismatch' }] });
      if (c.status !== 'draft') throw new Failure(409, 'CONFLICT', 'Only a draft calibration can be approved.', { reason: 'not_draft' });
      if (body.digest !== c.digest)
        throw new Failure(409, 'CONFLICT', 'The calibration changed since you reviewed it. Review the current one.', { reason: 'digest_mismatch' });
      if (c.paper_trades < c.paper_trades_required)
        throw new Failure(409, 'CONFLICT', `Needs ${c.paper_trades_required} closed paper trades of this calibration first.`, { reason: 'paper_record' });
      c.status = 'approved';
      c.approval = { actor_name: who(), occurred_at: w.now(), note: body.note ?? null };
      w.log('Live', `Calibration ${c.label} approved for live entries`);
      return { ...c };
    },
    revokeCalibration: (p, body) => {
      const c = find(p.calibrationId!);
      if (c.status !== 'revoked') {
        c.status = 'revoked';
        c.approval = null;
        w.log('Live', `Calibration ${c.label} revoked`);
      }
      void body;
      return { ...c };
    },
  };
}
