/** Prototype `strategies` and the strategy card dialog. */
import { useRef, useState, type FormEvent } from 'react';
import { api, apiX, type Schemas } from '../api/client';
import { dt } from '../ui/format';
import { toast } from '../shell/toast';
import { nonce } from '../ui/format';
import { Field, Notice } from '../ui/primitives';
import { openDialog } from '../shell/dialog';
import { useLoad } from '../state/hooks';
import { invalidateReads, ON_OPEN, useSharedRead } from '../state/reads';
import { Badge, Btn, EnvPill, Head, LinkTo, Pill, Row } from '../ui/primitives';
import { useAgentsStore } from './agents/data';
import { useStore } from '../state/store';
import { waiting } from './common';
import { Calibrations } from './calibrations/Calibrations';

type Strategy = Schemas['StrategyVersion'];

/**
 * Lifecycle (contracts/schemas/strategy-manifest.v1.json): draft, backtest, holdout, shadow, forward_paper, canary,
 * approved, quarantined. A version that has reached forward paper or beyond is "Paper certified"; the rest are "Research".
 */
const CERTIFIED = new Set(['forward_paper', 'canary', 'approved']);

/** Shows the listed version at once; the read of that version replaces it when it answers. */
function StrategyCard({ listed }: { listed: Strategy }) {
  // one shared read per version (state/reads.ts): reopening the library reuses it within the freshness window
  const { data: read } = useSharedRead<Strategy>('strategy-version:' + listed.strategy_version_id, () =>
    api.getStrategyVersion({ strategyVersionId: listed.strategy_version_id }),
  );
  const s = read ?? listed;
  return (
    <>
      <EnvPill x="research" />
      <p className="muted">{s.description}</p>
      {s.instrument ? <Row l="Instrument" r={s.instrument} /> : null}
      <Row l="Inputs" r={s.inputs} />
      <Row l="Invalidation" r={s.invalidation} />
      {s.known_failure ? <Row l="Known failure" r={s.known_failure} /> : null}
      <Row l="Validation" r={s.validation} />
      <div className="formactions">
        <LinkTo label="Compare in evaluation lab" route="lab" />
      </div>
      <ApprovalForm id={s.strategy_version_id} />
      <Calibrations id={s.strategy_version_id} />
    </>
  );
}

type StrategyApproval = Schemas['StrategyApproval'];

/**
 * Live approval of a strategy version (R3-6: only an approved version may trade in the live book). Reads
 * `GET /v1/strategy-approvals`, approves with the typed phrase `APPROVE <strategy_version_id>` and the content digest
 * the user was shown (a changed manifest answers 409), withdraws with a reason. 409 (quarantined, changed) and 403
 * show the server's message. Not in the reference: it reuses the dialog's form classes.
 */
const APPROVALS = 'strategy-approvals';

function ApprovalForm({ id }: { id: string }) {
  const { prefs } = useStore();
  // the approvals list through the shared reads layer (429 cool-down, retry after Retry-After); a write's answer stands
  // in for this version until the list is read again
  const list = useSharedRead<{ items: StrategyApproval[] }>(APPROVALS, () => apiX.listStrategyApprovals(), ON_OPEN);
  const [written, setApproval] = useState<StrategyApproval | null>();
  const listed = list.data ? (list.data.items.find((x) => x.strategy_version_id === id) ?? null) : undefined;
  const approval = written ?? listed;
  const [writeError, setError] = useState<string>();
  const readError = approval === undefined && list.error ? (list.transient ? `${list.error} Retrying in ${list.retryIn ?? 1} s.` : list.error) : undefined;
  const error = writeError ?? readError;
  const [pending, setPending] = useState(false);
  const [typed, setTyped] = useState('');
  const key = useRef('');
  const load = () => list.reload();
  const phrase = 'APPROVE ' + id;
  const event = approval?.approval ?? null;
  // a live approval of this workspace that still matches the manifest
  const approved = event?.action === 'approve' && event.current;

  const submit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (!approval) return;
    setPending(true);
    setError(undefined);
    key.current ||= nonce();
    try {
      const next = approved
        ? await apiX.withdrawStrategyVersion(id, 'Withdrawn from the strategy library', { idempotencyKey: key.current })
        : await apiX.approveStrategyVersion(id, { confirm: typed, content_digest: approval.content_digest }, { idempotencyKey: key.current });
      key.current = '';
      setApproval(next);
      invalidateReads(APPROVALS);
      setTyped('');
      toast(next.approval?.action === 'approve' ? 'Approved for live entries' : 'Live approval withdrawn');
    } catch (err) {
      key.current = '';
      setError(err instanceof Error ? err.message : String(err));
      void load();
    } finally {
      setPending(false);
    }
  };

  const who = (x: NonNullable<StrategyApproval['approval']>) =>
    (x.actor_name ?? 'A workspace member') + ' · ' + dt(x.occurred_at, prefs?.timezone);
  return (
    <form id="approvalForm" aria-label="Live approval" onSubmit={submit} style={{ marginTop: 18 }}>
      <div className="eyebrow">Live approval</div>
      {approval === undefined && !error ? <Notice>Loading…</Notice> : null}
      {approval === null ? <Notice>This version is not listed for live approval.</Notice> : null}
      {approval ? (
        <>
          <Row
            l="Live trading"
            r={<Pill cl={approval.live_eligible ? 'mint' : 'warn'}>{approval.live_eligible ? 'Eligible' : 'Not eligible'}</Pill>}
          />
          <Row l="Manifest" r={(approval.manifest_approved ? 'Approved' : 'Not approved') + ' · reviewer ' + (approval.reviewer ?? 'unreviewed')} />
          {event ? (
            <Row
              l={event.action === 'approve' ? 'Approved by' : 'Withdrawn by'}
              r={who(event) + (event.note ? ' · ' + event.note : '')}
            />
          ) : (
            <Row l="Workspace approval" r="None" />
          )}
          {event?.action === 'approve' && !event.current ? (
            <Notice cls="warn">This approval is void: the manifest changed after it was approved. Approve the current version again.</Notice>
          ) : null}
          {approval.status === 'quarantined' ? <Notice cls="bad">This version is quarantined and cannot be approved.</Notice> : null}
          {!approved ? (
            <Field label={'Type ' + phrase + ' to approve'} help={'Approves manifest ' + approval.content_digest.slice(0, 19) + '…'}>
              <input name="confirm" type="text" autoComplete="off" spellCheck={false} value={typed} onChange={(e) => setTyped(e.target.value)} />
            </Field>
          ) : null}
        </>
      ) : null}
      {error ? <Notice cls="bad">{error}</Notice> : null}
      {approval ? (
        <button
          type="submit"
          className={'btn ' + (approved ? 'danger' : 'primary')}
          disabled={pending || (!approved && typed !== phrase)}
        >
          {approved ? 'Withdraw approval' : 'Approve for live'}
        </button>
      ) : null}
    </form>
  );
}

export const openStrategy = (s: Strategy): void => openDialog(s.name + ' v' + s.version, <StrategyCard listed={s} />);

export default function Strategies() {
  const { strategies, errors } = useAgentsStore();
  useLoad(['strategies']);
  return (
    <>
      <Head
        title={
          <>
            Strategy <em>library</em>
          </>
        }
        sub="Versioned strategies with their evidence requirements and known failure conditions."
      />
      <div className="tiles">
        {strategies ? (
          strategies.map((s, i) => (
            <section className="card pad" key={s.strategy_version_id}>
              <Badge t={'S' + (i + 1)} i={i} />
              <h2 style={{ margin: '14px 0 2px', fontSize: 17 }}>{s.name}</h2>
              <p className="muted" style={{ margin: '0 0 8px', fontSize: 13 }}>
                {'Version ' + s.version + ' · research fixture'}
              </p>
              <Row l="Horizon" r={s.horizon} />
              <Row l="Observed score" r={s.observed_score_bp === null ? '—' : <span className="mono">{s.observed_score_bp.replace(/\.0+$/, '') + ' bp'}</span>} />
              <Row
                l="Validation stage"
                r={CERTIFIED.has(s.status) ? <Pill cl="mint">Paper certified</Pill> : <Pill cl="warn">Research</Pill>}
              />
              <div className="formactions">
                <Btn label="Strategy card" action="strategy" arg={String(i)} onClick={() => openStrategy(s)} />
              </div>
            </section>
          ))
        ) : (
          <section className="card pad">{waiting(errors.strategies)}</section>
        )}
      </div>
    </>
  );
}
