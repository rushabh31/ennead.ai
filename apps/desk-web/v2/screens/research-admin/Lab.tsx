/** Evaluation lab: baseline, news analyst and full team on identical triggers. */
import { useEffect, useRef, useState, type FormEvent } from 'react';
import { api, type Schemas } from '../../../src/api/client';
import { toast } from '../../../src/shell/toast';
import { useStore } from '../../../src/state/store';
import { nonce } from '../../../src/ui/format';
import { Button, Empty, Input, Money, Notice, PageHead, Panel, Pill, Select, Table } from '../../design/primitives';
import { FieldH, Opts, SAVED, Waiting, toastError } from './shared';

type Dataset = Schemas['Evaluation']['dataset'];
type Evaluation = Schemas['Evaluation'];

const POLL_MS = 1000;
const MIN_CAPITAL = 2050;

const stateWord = (s: Evaluation['status']) =>
  s === 'running' ? <Pill tone="live">In flight</Pill> : s === 'failed' ? <Pill tone="loss">Failed</Pill> : <Pill>Complete</Pill>;

export default function LabScreen() {
  const { evaluations, refetch, errors } = useStore();
  const [pending, setPending] = useState(false);
  const [capitalError, setCapitalError] = useState<string>();
  const attempt = useRef({ signature: '', key: '' });
  const refresh = useRef(refetch);
  refresh.current = refetch;
  /** latest single read of each evaluation the list still reports as running */
  const [polled, setPolled] = useState<Record<string, Evaluation>>({});
  const shown = (evaluations ?? []).map((e) => (e.status === 'running' ? (polled[e.evaluation_id] ?? e) : e));
  const running = shown
    .filter((e) => e.status === 'running')
    .map((e) => e.evaluation_id)
    .join();

  useEffect(() => {
    if (!running) return;
    let alive = true;
    const poll = async (evaluationId: string) => {
      try {
        const next = await api.getEvaluation({ evaluationId });
        if (!alive) return;
        setPolled((p) => ({ ...p, [evaluationId]: next }));
        if (next.status !== 'running') await refresh.current(['evaluations', 'activity']);
      } catch {
        // the next tick reads it again
      }
    };
    const timer = setInterval(() => running.split(',').forEach((id) => void poll(id)), POLL_MS);
    return () => {
      alive = false;
      clearInterval(timer);
    };
  }, [running]);

  const submit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const form = e.currentTarget;
    const d = new FormData(form);
    const body = { dataset: String(d.get('dataset')) as Dataset, capital: String(d.get('capital')) };
    if (!(Number(body.capital) >= MIN_CAPITAL)) return setCapitalError('Starting capital must be at least $2,050.00.');
    setCapitalError(undefined);
    const signature = body.dataset + '|' + body.capital;
    if (attempt.current.signature !== signature) attempt.current = { signature, key: nonce() };
    setPending(true);
    try {
      await api.startEvaluation({ strategyVersionId: 'event-continuation@3' }, body, { idempotencyKey: attempt.current.key });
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

  return (
    <div className="ra-page">
      <PageHead title="Evaluation lab" lede="Compare a deterministic baseline, one analyst and the full team." />
      <Panel title="Run a controlled comparison">
        <form className="ra-form" onSubmit={submit} noValidate>
          <div className="ra-cols">
            <FieldH label="Dataset">
              <Select name="dataset" defaultValue="Earnings session">
                <Opts options={['Earnings session', 'Wide-spread session']} />
              </Select>
            </FieldH>
            <FieldH label="Starting capital · USD" help={'Minimum $2,050.00.'} error={capitalError}>
              <Input
                name="capital"
                defaultValue={MIN_CAPITAL}
                type="number"
                required
                min={MIN_CAPITAL}
                step="0.01"
                aria-invalid={!!capitalError}
                onChange={() => setCapitalError(undefined)}
              />
            </FieldH>
          </div>
          <div className="d-actions" style={{ justifyContent: 'flex-start', marginTop: 0 }}>
            <Button type="submit" kind="primary" busy={pending}>
              {pending ? 'Starting…' : 'Run fixture comparison'}
            </Button>
          </div>
        </form>
      </Panel>
      <h2 style={{ fontSize: 'var(--t-lg)', fontWeight: 600, marginTop: 'var(--s-2)' }}>Experiments</h2>
      {!evaluations ? (
        <Waiting error={errors?.evaluations} />
      ) : shown.length ? (
        shown.map((e) => (
          <Panel
            key={e.evaluation_id}
            title={e.dataset}
            actions={stateWord(e.status)}
            flush
          >
            <Table
              label={e.dataset + ' evaluation variants'}
              rows={e.variants}
              rowKey={(v) => v.label}
              columns={[
                { key: 'variant', header: 'Variant', cell: (v) => v.label },
                {
                  key: 'net',
                  header: 'Net result',
                  numeric: true,
                  cell: (v) => (v.net_result == null ? <span className="ra-struck">{e.status === 'failed' ? 'Failed' : 'Pending'}</span> : <Money value={v.net_result} signed />),
                },
                {
                  key: 'trades',
                  header: 'Trade count',
                  numeric: true,
                  cell: (v) => (v.trade_count == null ? <span className="ra-struck">{e.status === 'failed' ? 'Failed' : 'Pending'}</span> : String(v.trade_count)),
                },
                { key: 'cost', header: 'Model cost', numeric: true, cell: (v) => (v.model_cost == null ? '—' : <Money value={v.model_cost} />) },
              ]}
            />
            <p style={{ padding: 'var(--s-2) var(--s-4) var(--s-4)', color: 'var(--ink-2)', fontSize: 'var(--t-sm)' }}>
              Starting capital <Money value={e.capital} />
            </p>
          </Panel>
        ))
      ) : (
        <Panel title="No experiments yet">
          <Empty>Run a comparison to see illustrative cost differences on identical triggers.</Empty>
        </Panel>
      )}
      {errors?.evaluations && evaluations ? <Notice tone="loss">{errors.evaluations}</Notice> : null}
    </div>
  );
}
