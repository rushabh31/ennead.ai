/** Broker connections: setup drafts, tests and capabilities. Live execution stays disabled. */
import { useState, type FormEvent } from 'react';
import { api, type Schemas } from '../../../src/api/client';
import { toast } from '../../../src/shell/toast';
import { useStore } from '../../../src/state/store';
import { Actions, Button, Dialog, Input, LinkButton, Notice, PageHead, Pill, Select, Skeleton } from '../../design/primitives';
import { Fact, Facts, FieldH, Opts, SAVED, Waiting, errorMessage, toastError } from './shared';

type Connection = Schemas['Connection'];
type Capabilities = Schemas['broker-capabilities.v1'];
type TestResult = Schemas['ConnectionTestResult'];

const ALPACA_ENDPOINTS: Record<string, string> = {
  Paper: 'https://paper-api.alpaca.markets',
  Live: 'https://api.alpaca.markets',
};

const yes = (b: boolean) => (b ? 'Yes' : 'No');

function BrokerForm({ connection, onDone }: { connection: Connection; onDone: () => void }) {
  const { refetch } = useStore();
  const alpaca = connection.broker === 'alpaca';
  const draft = connection.draft;
  const [env, setEnv] = useState<string>(draft?.environment ?? (alpaca ? 'Paper' : 'Live'));
  const [endpoint, setEndpoint] = useState(draft?.endpoint || (alpaca ? ALPACA_ENDPOINTS.Paper! : 'https://agent.robinhood.com/mcp/trading'));
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string>();

  const submit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const d = new FormData(e.currentTarget);
    const body = {
      environment: env,
      alias: String(d.get('alias')),
      ref: String(d.get('ref')),
      endpoint,
    } as Schemas['ConnectionDraft'];
    setError(undefined);
    setPending(true);
    try {
      await api.saveConnectionDraft({ connectionId: connection.connection_id }, body);
      toast(SAVED);
      await refetch(['connections', 'activity']);
      onDone();
    } catch (err) {
      setError(errorMessage(err));
      setPending(false);
    }
  };

  return (
    <form className="ra-form" onSubmit={submit}>
      <Notice tone="plan">
        Save a setup draft. Live execution is disabled in this release; paper credentials are read by the account worker only.
      </Notice>
      <FieldH label="Environment">
        <Select
          name="environment"
          value={env}
          onChange={(e) => {
            setEnv(e.target.value);
            if (alpaca) setEndpoint(ALPACA_ENDPOINTS[e.target.value]!);
          }}
        >
          <Opts options={alpaca ? ['Paper', 'Live'] : ['Live']} />
        </Select>
      </FieldH>
      <FieldH label="Account alias">
        <Input name="alias" defaultValue={draft?.alias || ''} required placeholder="Trading account" />
      </FieldH>
      <FieldH label={alpaca ? 'Broker credential reference' : 'MCP authorization reference'} help="A vault path. The credential itself is never entered or shown here.">
        <Input name="ref" defaultValue={draft?.ref || 'vault:broker/'} required pattern="vault:.+" />
      </FieldH>
      <FieldH label="Gateway endpoint">
        <Input name="endpoint" type="url" required value={endpoint} onChange={(e) => setEndpoint(e.target.value)} />
      </FieldH>
      {error ? <Notice tone="loss">{error}</Notice> : null}
      <Actions>
        <Button onClick={onDone}>Cancel</Button>
        <Button type="submit" kind="primary" busy={pending}>
          Save integration draft
        </Button>
      </Actions>
    </form>
  );
}

function CapabilityList({ c }: { c: Capabilities }) {
  return (
    <>
      <Facts>
        <Fact l="Support status">{c.support_status.replace('_', ' ')}</Fact>
        <Fact l="Environment">{c.environment}</Fact>
        <Fact l="Sides">{c.sides.join(', ')}</Fact>
        <Fact l="Order types">{c.order_types.join(', ')}</Fact>
        <Fact l="Time in force">{c.time_in_force.join(', ')}</Fact>
        <Fact l="Fractional shares">{c.fractional_increment ?? 'Whole shares only'}</Fact>
        <Fact l="Order preview">{yes(c.preview)}</Fact>
        <Fact l="Replace orders">{yes(c.replace)}</Fact>
        <Fact l="Native stop">{yes(c.native_stop)}</Fact>
        <Fact l="Brackets and OCO">{yes(c.brackets_oco)}</Fact>
        <Fact l="Reduce only">{yes(c.reduce_only)}</Fact>
        <Fact l="Safe order resubmit">{yes(c.idempotent_client_order_id)}</Fact>
        <Fact l="Fill stream">{yes(c.fill_stream)}</Fact>
        <Fact l="History lookback">{c.history_lookback_days + ' days'}</Fact>
        <Fact l="Rate limit">{c.rate_limit_per_minute + ' / min'}</Fact>
        <Fact l="Reconciliation delay">{c.expected_reconciliation_delay_ms + ' ms'}</Fact>
        {c.tested_at ? <Fact l="Last tested">{new Date(c.tested_at).toLocaleString()}</Fact> : null}
        {c.degraded_flags.length ? <Fact l="Degraded">{c.degraded_flags.join(', ')}</Fact> : null}
      </Facts>
      {c.mcp ? (
        <Facts>
          {c.mcp.server_name ? <Fact l="MCP server">{c.mcp.server_name}</Fact> : null}
          {c.mcp.protocol_version ? <Fact l="Protocol">{c.mcp.protocol_version}</Fact> : null}
          {c.mcp.tools?.length ? <Fact l="Pinned tools">{c.mcp.tools.map((t) => t.name + ' (' + t.access + ')').join(', ')}</Fact> : null}
        </Facts>
      ) : null}
    </>
  );
}

function Detail({ connection }: { connection: Connection }) {
  const [caps, setCaps] = useState<Capabilities>();
  const [test, setTest] = useState<TestResult>();
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState<'caps' | 'test'>();
  const { refetch } = useStore();
  const run = async (kind: 'caps' | 'test') => {
    setBusy(kind);
    setError(undefined);
    try {
      if (kind === 'caps') setCaps(await api.getConnectionCapabilities({ connectionId: connection.connection_id }));
      else {
        setTest(await api.testConnection({ connectionId: connection.connection_id }));
        await refetch(['connections', 'activity']);
      }
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(undefined);
    }
  };
  return (
    <div className="ra-sub">
      <Actions>
        <Button size="sm" onClick={() => void run('test')} busy={busy === 'test'} aria-label={'Test ' + connection.name}>
          Test connection
        </Button>
        <Button size="sm" onClick={() => void run('caps')} busy={busy === 'caps'} aria-label={'Capabilities of ' + connection.name}>
          Load capabilities
        </Button>
      </Actions>
      {error ? <Notice tone="loss">{error}</Notice> : null}
      {busy && !error ? <Skeleton lines={2} /> : null}
      {test ? (
        <section aria-label="Connection test">
          <p>
            <Pill tone={test.ok ? 'live' : 'loss'}>{test.ok ? 'Test passed' : 'Test failed'}</Pill>
          </p>
          <ul className="ra-checks" style={{ marginTop: 'var(--s-2)' }}>
            {test.checks.map((c) => (
              <li key={c.name}>
                <b data-ok={c.ok}>{c.ok ? 'Pass' : 'Fail'}</b>
                <span>
                  {c.name}
                  {c.message ? ' · ' + c.message : ''}
                </span>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
      {caps ? <CapabilityList c={caps} /> : null}
    </div>
  );
}

/** Board word from the real status label. */
const tone = (c: Connection): 'live' | 'plan' | 'neutral' =>
  c.status_label === 'Paper engine' || c.status_label === 'Paper tested' ? 'live' : c.status_label === 'Draft configured' ? 'plan' : 'neutral';

export default function BrokersScreen() {
  const { connections, errors } = useStore();
  const [open, setOpen] = useState<Connection | null>(null);
  const [details, setDetails] = useState<string>();
  const close = () => setOpen(null);
  return (
    <div className="ra-page">
      <PageHead title="Broker connections" lede="Select the execution source for paper trading or review a live integration." />
      <Notice tone="plan">Live trading is disabled in this release. Broker setup is saved as a draft and never places a live order.</Notice>
      {connections ? (
        <ul className="ra-list">
          {connections.map((c) => {
            const simulator = c.broker === 'simulator';
            return (
              <li key={c.connection_id} className="ra-item">
                <div className="ra-item-head">
                  <div>
                    <h2>{c.name}</h2>
                    <small>{c.subtitle}</small>
                  </div>
                  <Pill tone={tone(c)}>{c.status_label}</Pill>
                </div>
                <Facts>
                  <Fact l="Status">{c.status_label}</Fact>
                  <Fact l="Execution">{c.execution_label}</Fact>
                  <Fact l="Environment">{c.environment}</Fact>
                  {c.draft ? <Fact l="Draft alias">{c.draft.alias}</Fact> : null}
                  {c.support_status ? <Fact l="Support">{c.support_status.replace('_', ' ')}</Fact> : null}
                </Facts>
                <div className="d-actions">
                  <Button onClick={() => setOpen(c)} aria-label={(simulator ? 'Inspect simulator ' : 'Configure integration ') + c.name}>
                    {simulator ? 'Inspect simulator' : 'Configure integration'}
                  </Button>
                  <Button onClick={() => setDetails(details === c.connection_id ? undefined : c.connection_id)} aria-expanded={details === c.connection_id}>
                    Test and capabilities
                  </Button>
                </div>
                {details === c.connection_id ? <Detail connection={c} /> : null}
              </li>
            );
          })}
        </ul>
      ) : (
        <Waiting error={errors?.connections} />
      )}
      <Dialog open={!!open} title={open ? (open.broker === 'simulator' ? open.name : open.name + ' integration') : ''} onClose={close}>
        {open?.broker === 'simulator' ? (
          <div className="ra-form">
            <div>
              <Pill tone="live">Paper engine</Pill>
            </div>
            <p>
              Executes the seeded KITE scenario in the local paper simulator. Partial fills, duplicate-fill suppression and trade economics follow the seeded fill schedule.
            </p>
            <div>
              <LinkButton href="#orders">View orders</LinkButton>
            </div>
          </div>
        ) : open ? (
          <BrokerForm key={open.connection_id} connection={open} onDone={close} />
        ) : null}
      </Dialog>
    </div>
  );
}
