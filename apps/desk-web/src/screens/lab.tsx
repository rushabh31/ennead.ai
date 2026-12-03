/** Prototype `lab` and the `evalForm` submit. */
import { useEffect, useRef, useState, type FormEvent } from 'react';
import { api, type Schemas } from '../api/client';
import { toast } from '../shell/toast';
import { useLoad } from '../state/hooks';
import { fetchRead, peekRead } from '../state/reads';
import { nonce } from '../ui/format';
import { copy } from '../copy';
import { useStore } from '../state/store';
import { Card, Empty, Field, Head, Input, Notice, Select, Table } from '../ui/primitives';
import { useAgentsStore } from './agents/data';
import { plainMoney } from './agents/rules';
import { SAVED, toastError, waiting } from './common';

type Dataset = Schemas['Evaluation']['dataset'];

/** a running evaluation is re-read this often while the tab is visible (one shared read per evaluation) */
const POLL_MS = 3000;

export default function Lab() {
  const { evaluations, strategies, mandates, refetch, errors } = useAgentsStore();
  useLoad(['evaluations', 'strategies', 'mandates']);
  // A real workspace has no recorded sessions to compare on.
  const real = useStore().summary?.workspace_kind === 'real';
  const [pending, setPending] = useState(false);
  const attempt = useRef({ signature: '', key: '' });
  const refresh = useRef(refetch);
  refresh.current = refetch;
  /** latest single read of each evaluation the list still reports as running */
  const [polled, setPolled] = useState<Record<string, Schemas['Evaluation']>>({});
  const shown = (evaluations ?? []).map((e) => (e.status === 'running' ? (polled[e.evaluation_id] ?? e) : e));
  const running = shown
    .filter((e) => e.status === 'running')
    .map((e) => e.evaluation_id)
    .join();

  useEffect(() => {
    if (!running) return;
    let alive = true;
    // through the shared reads layer: the client's 429 cool-down applies, concurrent reads share one request
    const poll = async (evaluationId: string) => {
      const key = 'evaluation:' + evaluationId;
      await fetchRead(key, () => api.getEvaluation({ evaluationId }), POLL_MS - 250);
      const next = peekRead<Schemas['Evaluation']>(key).data;
      if (!alive || !next) return;
      setPolled((p) => ({ ...p, [evaluationId]: next }));
      if (next.status !== 'running') await refresh.current(['evaluations', 'activity']);
    };
    const timer = setInterval(() => {
      if (document.visibilityState !== 'hidden') running.split(',').forEach((id) => void poll(id));
    }, POLL_MS);
    return () => {
      alive = false;
      clearInterval(timer);
    };
  }, [running]);

  /** The strategy version the book's mandate has approved; the form itself has no strategy field. */
  const strategyVersionId = mandates?.[0]?.strategy_version_ids?.[0] ?? strategies?.[0]?.strategy_version_id;

  const submit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const form = e.currentTarget;
    const d = new FormData(form);
    const body = { dataset: String(d.get('dataset')) as Dataset, capital: String(d.get('capital')) };
    if (!strategyVersionId) return toast('The strategy library is still loading.');
    const signature = strategyVersionId + '|' + body.dataset + '|' + body.capital;
    if (attempt.current.signature !== signature) attempt.current = { signature, key: nonce() };
    setPending(true);
    try {
      await api.startEvaluation({ strategyVersionId }, body, { idempotencyKey: attempt.current.key });
      attempt.current = { signature: '', key: '' };
      form.reset();
      toast(SAVED);
      await refetch(['evaluations', 'activity']);
    } catch (error) {
      toastError(error);
    } finally {
      setPending(false);
    }
  };

  const rows = shown.flatMap((e) =>
    e.variants.map((v) => {
      const missing = e.status === 'failed' ? 'Failed' : 'Pending';
      return {
        key: e.evaluation_id + v.label,
        cells: [
          e.dataset,
          v.label,
          v.net_result == null ? missing : <span className="mono">{plainMoney(v.net_result)}</span>,
          v.trade_count == null ? missing : String(v.trade_count),
        ],
      };
    }),
  );

  return (
    <>
      <Head
        title={
          <>
            Evaluation <em>lab</em>
          </>
        }
        sub="Compare a deterministic baseline, one analyst and the full team on identical triggers."
      />
      <div className="grid2">
        <div>
          <Card title="Experiments">
            {!evaluations ? (
              waiting(errors.evaluations)
            ) : rows.length ? (
              <Table
                headers={['Dataset', 'Variant', 'Net result', 'Trades']}
                rows={rows.map((r) => r.cells)}
                rowKeys={rows.map((r) => r.key)}
                numCols={[2, 3]}
              />
            ) : (
              <Empty>Run a comparison to see illustrative cost differences on identical triggers.</Empty>
            )}
          </Card>
        </div>
        <div>
          <Card title="Run a controlled comparison">
            <form id="evalForm" className="pad" onSubmit={submit}>
              <Field label="Dataset">
                <Select name="dataset" options={['Earnings session', 'Wide-spread session']} value="Earnings session" />
              </Field>
              <Field label="Starting capital · USD">
                <Input name="capital" value={2050} type="number" required min="2050" step="0.01" />
              </Field>
              {real ? <Notice>{copy.deskStatus.recordedUnavailable}</Notice> : null}
              <button type="submit" className="btn primary" disabled={pending || real}>
                Run fixture comparison
              </button>
            </form>
          </Card>
        </div>
      </div>
    </>
  );
}
