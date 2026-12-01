/** Review paper proposal: approve, decline or requote, with the exact terms. Ported from the old dialog. */
import { useRef, useState } from 'react';
import { api, ApiError, type Schemas } from '../../../src/api/client';
import { setUi } from '../../../src/room/uiState';
import { toast } from '../../../src/shell/toast';
import { useStore } from '../../../src/state/store';
import { moneyStr, nonce } from '../../../src/ui/format';
import { Actions, Button, Dialog, Empty, Notice, Pill, Row, Skeleton } from '../../design/primitives';
import { useLoadOnce } from './load';
import { errorMessage } from './Transport';

const needsRequote = (e: ApiError) => e.status === 410 || e.code === 'EXPIRED' || e.code === 'REQUOTE_REQUIRED';
const wasApproved = (status: string) => status === 'approved' || status === 'auto_authorized';
const sessionTime = (iso: string) =>
  new Date(iso).toLocaleTimeString('en-US', { hour: '2-digit', minute: '2-digit', timeZone: 'America/New_York' }) + ' ET';

interface Props {
  decisionId: string | null;
  /** the run clock, so expiry is judged in session time and never against the wall clock */
  now: string | undefined;
  onClose: () => void;
  onSwitch: (decisionId: string) => void;
}

export function ReviewDialog({ decisionId, now, onClose, onSwitch }: Props) {
  return (
    <Dialog open={decisionId !== null} title="Review paper proposal" onClose={onClose}>
      {decisionId ? <ReviewBody key={decisionId} decisionId={decisionId} now={now} onClose={onClose} onSwitch={onSwitch} /> : null}
    </Dialog>
  );
}

function ReviewBody({ decisionId, now, onClose, onSwitch }: Omit<Props, 'decisionId'> & { decisionId: string }) {
  const store = useStore();
  const loaded = useLoadOnce(() => api.getDecision({ decisionId }), [decisionId]);
  const [pending, setPending] = useState(false);
  const [problem, setProblem] = useState<{ message: string; requote: boolean }>();
  // one key per pending action, so a retry is recognised as the same request
  const keys = useRef({ approve: nonce(), decline: nonce(), requote: nonce() });

  if (store.mode !== 'paper') return <Empty>Proposals are reviewed in the paper workspace.</Empty>;
  const decision: Schemas['Decision'] | undefined = loaded.data;
  if (!decision) return loaded.error ? <Notice tone="loss">{loaded.error}</Notice> : <Skeleton lines={5} />;

  const refresh = () => void store.refetch(['runs', 'summary', 'activity']);
  const follow = (runId: string) => {
    setUi({ runId, startedRunId: runId, reload: Date.now() });
    refresh();
    onClose();
  };

  const approve = async () => {
    setPending(true);
    setProblem(undefined);
    const proposal = decision.proposal as unknown as { account_id: string; environment: Schemas['Environment'] };
    try {
      await api.approveDecision(
        { decisionId },
        { proposal_digest: decision.proposal_digest, account_id: proposal.account_id, environment: proposal.environment, expires_at: decision.expires_at },
        { idempotencyKey: keys.current.approve },
      );
      follow(decision.run_id);
    } catch (error) {
      if (error instanceof ApiError) {
        if (needsRequote(error)) setProblem({ message: error.message, requote: true });
        else {
          toast(error.message);
          onSwitch(decisionId);
          setPending(false);
          return;
        }
      } else {
        // the request may have landed: ask for the decision before offering a retry
        const latest = await api.getDecision({ decisionId }).catch(() => undefined);
        if (latest && wasApproved(latest.status)) return follow(latest.run_id);
        setProblem({ message: errorMessage(error), requote: false });
      }
      setPending(false);
    }
  };

  const decline = async () => {
    setPending(true);
    try {
      await api.declineDecision({ decisionId }, {}, { idempotencyKey: keys.current.decline });
      onClose();
      refresh();
      setUi({ reload: Date.now() });
      toast('Declined');
    } catch (error) {
      toast(errorMessage(error));
      setPending(false);
    }
  };

  const requote = async () => {
    setPending(true);
    try {
      const next = await api.requoteDecision({ decisionId }, undefined, { idempotencyKey: keys.current.requote });
      setUi({ reload: Date.now() });
      refresh();
      onSwitch(next.decision_id);
    } catch (error) {
      toast(errorMessage(error));
      setPending(false);
    }
  };

  const { review, status, gate_message } = decision;
  const expired = status === 'expired' || (now !== undefined && Date.parse(decision.expires_at) <= Date.parse(now) && status === 'pending_approval');
  const open = status === 'pending_approval';
  const stale = expired || !!problem?.requote;
  const message = problem?.message ?? gate_message ?? (expired ? 'This proposal has expired.' : null);
  const left = now ? Math.max(0, Math.round((Date.parse(decision.expires_at) - Date.parse(now)) / 60_000)) : null;

  return (
    <>
      <Pill tone="plan">Paper account</Pill>
      <h3 className="rm-dialog-head">{review.headline}</h3>
      <Row l="Mandate" r={review.mandate_name} />
      <Row l="Cash reservation" r={moneyStr(review.cash_reservation)} />
      <Row l="Planned loss allowance" r={moneyStr(review.planned_loss_allowance)} />
      <Row l="Stop trigger" r={moneyStr(review.stop_trigger)} />
      <Row l="Modeled gap loss" r={'−' + moneyStr(review.modeled_gap_loss.replace(/^-/, ''))} />
      <Row l="Expected model cost" r={moneyStr(review.expected_model_cost)} />
      <Row l="Expires (session time)" r={sessionTime(decision.expires_at) + (open && !expired && left !== null ? ` · ${left} min left` : '')} />
      <Row l="Proposal digest" r={<code className="rm-digest" title={decision.proposal_digest}>{decision.proposal_digest.slice(0, 19)}…</code>} />
      {message ? <Notice tone={stale ? 'plan' : 'loss'}>{message}</Notice> : null}
      <Actions>
        {open ? (
          <Button disabled={pending} onClick={decline}>
            Decline proposal
          </Button>
        ) : null}
        {stale ? (
          <Button kind="primary" busy={pending} onClick={requote}>
            Review revised terms
          </Button>
        ) : open && !gate_message ? (
          <Button kind="primary" busy={pending} onClick={approve} data-do="approve">
            Approve and stream paper trade
          </Button>
        ) : null}
      </Actions>
    </>
  );
}
