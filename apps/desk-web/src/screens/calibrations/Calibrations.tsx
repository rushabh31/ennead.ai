/**
 * The Calibrations section of the strategy card dialog (design 7.6), after the Live approval form. It lists this
 * strategy version's stored calibrations, newest first, and lets a person approve one (typed phrase and the digest
 * they reviewed) or revoke it. Every figure is a server string; the browser does no arithmetic. Not in the reference:
 * it reuses the dialog's classes (eyebrow, muted, mono, row, formactions, btn primary and danger).
 */
import { useRef, useState, type FormEvent } from 'react';
import { apiX, type Schemas } from '../../api/client';
import { toast } from '../../shell/toast';
import { Field, Notice, Row } from '../../ui/primitives';
import { dt, nonce } from '../../ui/format';
import { invalidateReads, ON_OPEN, useSharedRead } from '../../state/reads';
import { useStore } from '../../state/store';

type Calibration = Schemas['Calibration'];

/** support reason codes (design 4.7) in plain words */
export const REASON_WORDS: Record<string, string> = {
  selection_failed: 'The selection window did not find a profitable setup.',
  too_few_trades: 'Too few trades in the evaluation window.',
  too_few_sessions: 'Too few sessions with a trade.',
  short_span: 'The trades cover too short a span of sessions.',
  stale: 'The most recent sessions have too few trades.',
  thin_data: 'The price data is too thin.',
  no_exit_policy: 'The strategy has no exit policy that resolves.',
  price_out_of_range: 'The price is out of the supported range.',
};

const STATUS_WORDS: Record<string, string> = {
  draft: 'Draft',
  approved: 'Approved for live',
  expired: 'Expired',
  revoked: 'Revoked',
  suspended: 'Suspended',
  superseded: 'Superseded',
  stale_manifest: 'Manifest changed',
  unsupported: 'No model support',
};

const key = (id: string) => 'calibrations:' + id;

function Block({ c, onWritten }: { c: Calibration; onWritten: (next: Calibration) => void }) {
  const { prefs } = useStore();
  const [typed, setTyped] = useState('');
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string>();
  const idem = useRef('');
  const open = c.status === 'draft' || c.status === 'approved';
  const ready = c.status === 'draft' && c.paper_trades >= c.paper_trades_required;

  const run = async (call: (k: string) => Promise<Calibration>, done: string) => {
    setPending(true);
    setError(undefined);
    idem.current ||= nonce();
    try {
      const next = await call(idem.current);
      idem.current = '';
      setTyped('');
      onWritten(next);
      toast(done);
    } catch (err) {
      idem.current = '';
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setPending(false);
    }
  };
  const submit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (!ready) return;
    void run(
      (k) => apiX.approveCalibration(c.calibration_id, { confirm: typed, digest: c.digest }, { idempotencyKey: k }),
      'Calibration approved for live entries',
    );
  };
  const reasons = !c.model_support ? c.support_reasons : [];
  const dash = (v: string | null, unit = '') => (v === null ? '—' : v + unit);

  return (
    <form aria-label={'Calibration ' + c.label} onSubmit={submit} style={{ marginTop: 12 }}>
      <p className="mono" style={{ margin: '0 0 4px' }}>
        {c.symbol + ' · ' + c.label}
      </p>
      <Row l="Status" r={STATUS_WORDS[c.status] ?? c.status} />
      <Row l="Label" r={<span className="mono">{c.label}</span>} />
      <Row l="Trades" r={c.sample_size + ' trades · ' + c.trade_sessions + ' sessions'} />
      <Row l="Out-of-sample window" r={c.evaluation_from + ' to ' + c.evaluation_to} />
      <Row l="Expected payoff" r={dash(c.ev_net)} />
      <Row l="Conservative payoff" r={dash(c.lower_bound)} />
      <Row l="Tail loss" r={dash(c.es95)} />
      <Row l="Score" r={dash(c.score_bp, ' bp')} />
      <Row l="Feed" r={c.feed.toUpperCase()} />
      <Row l="Valid until" r={dt(c.valid_until, prefs?.timezone)} />
      <Row l="Paper trades" r={c.paper_trades + ' of ' + c.paper_trades_required} />
      {c.approval ? <Row l="Approved by" r={(c.approval.actor_name ?? 'A workspace member') + ' · ' + dt(c.approval.occurred_at, prefs?.timezone)} /> : null}
      {c.suspension ? (
        <Notice cls="bad">{'Suspended ' + dt(c.suspension.occurred_at, prefs?.timezone) + ': ' + c.suspension.reason_code.replace(/_/g, ' ') + '.'}</Notice>
      ) : null}
      {reasons.length ? (
        <Notice cls="warn">
          {reasons.map((r) => (
            <div key={r}>{REASON_WORDS[r] ?? r}</div>
          ))}
        </Notice>
      ) : null}
      {c.status === 'draft' ? (
        <Field
          label={'Type ' + c.approve_phrase + ' to approve'}
          help={ready ? 'Approves digest ' + c.digest.slice(0, 19) + '…' : 'Approval opens after ' + c.paper_trades_required + ' closed paper trades.'}
        >
          <input name="confirm" type="text" autoComplete="off" spellCheck={false} value={typed} onChange={(e) => setTyped(e.target.value)} />
        </Field>
      ) : null}
      {error ? <Notice cls="bad">{error}</Notice> : null}
      <div className="formactions">
        {c.status === 'draft' ? (
          <button type="submit" className="btn primary" disabled={pending || !ready || typed !== c.approve_phrase}>
            Approve for live
          </button>
        ) : null}
        {open ? (
          <button
            type="button"
            className="btn danger"
            disabled={pending}
            onClick={() => void run((k) => apiX.revokeCalibration(c.calibration_id, undefined, { idempotencyKey: k }), 'Calibration revoked')}
          >
            Revoke
          </button>
        ) : null}
      </div>
    </form>
  );
}

export function Calibrations({ id }: { id: string }) {
  const list = useSharedRead<{ items: Calibration[] }>(key(id), () => apiX.listCalibrations({ strategy_version_id: id }), ON_OPEN);
  const [written, setWritten] = useState<Record<string, Calibration>>({});
  const error = list.error ? (list.transient ? `${list.error} Retrying in ${list.retryIn ?? 1} s.` : list.error) : undefined;
  const items = list.data?.items.map((c) => written[c.calibration_id] ?? c);
  return (
    <section aria-label="Calibrations" style={{ marginTop: 18 }}>
      <div className="eyebrow">Calibrations</div>
      <p className="muted">A calibration is evidence from past data. It does not promise a profit. Live trading has never run against real Alpaca.</p>
      {items === undefined && !error ? <Notice>Loading…</Notice> : null}
      {error && items === undefined ? <Notice cls="bad">{error}</Notice> : null}
      {items && items.length === 0 ? <Notice>No calibrations yet. Run deskctl calibrate.</Notice> : null}
      {items?.map((c) => (
        <Block
          key={c.calibration_id}
          c={c}
          onWritten={(next) => {
            setWritten((m) => ({ ...m, [next.calibration_id]: next }));
            invalidateReads(key(id));
          }}
        />
      ))}
    </section>
  );
}
