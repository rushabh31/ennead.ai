/** Providers & API: add or update, probe, enable or disable, and read model capabilities. */
import { useState, type FormEvent } from 'react';
import { api, type Schemas } from '../../../src/api/client';
import { previewTests } from '../../../src/room/uiState';
import { presets, sessionKeyLoaded, type ProviderType } from '../../../src/screens/f2/providerRules';
import { toast } from '../../../src/shell/toast';
import { useStore } from '../../../src/state/store';
import { Actions, Button, Dialog, Empty, Input, Money, Notice, PageHead, Pill, Select, Skeleton } from '../../design/primitives';
import { Fact, Facts, FieldH, Opts, SAVED, Waiting, errorMessage, toastError, useLoad } from './shared';

type Provider = Schemas['Provider'];
type Method = Schemas['ProviderInput']['method'];

const methodOf = (p: Provider | undefined): Method =>
  !p ? 'fixture' : p.credential === 'session' || p.credential === 'fixture' || p.credential === 'none' ? p.credential : 'vault';

/** Board word for a provider, from its real fields. */
function health(p: Provider): { tone: 'plan' | 'live' | 'loss' | 'neutral'; text: string } {
  if (p.disabled_at) return { tone: 'neutral', text: 'Disabled' };
  if (p.credential === 'session' && !sessionKeyLoaded(p)) return { tone: 'plan', text: 'Re-enter key' };
  if (p.last_check?.status === 'failed') return { tone: 'loss', text: 'Check failed' };
  if (p.verified) return { tone: 'live', text: 'Fixture verified' };
  return { tone: 'plan', text: 'Untested' };
}

function ProviderForm({ provider, onDone }: { provider?: Provider; onDone: () => void }) {
  const { profiles, refetch } = useStore();
  const [method, setMethod] = useState<Method>(methodOf(provider));
  const [type, setType] = useState<ProviderType>(provider?.type ?? 'OpenAI');
  const [endpoint, setEndpoint] = useState(provider?.endpoint ?? presets.OpenAI[1]);
  const [models, setModels] = useState(provider?.models.join(', ') ?? '');
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string>();

  const submit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const d = new FormData(e.currentTarget);
    const text = (k: string) => String(d.get(k) ?? '');
    const list = [...new Set(models.split(',').map((s) => s.trim()).filter(Boolean))];
    const name = text('name').trim();
    if (!list.length || !name) return setError('Enter a name and at least one model identifier.');
    let url: URL;
    try {
      url = new URL(endpoint);
    } catch {
      return setError('Enter a valid endpoint URL.');
    }
    if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password || url.search || url.hash)
      return setError('Use an HTTP(S) base URL without embedded credentials or query parameters.');
    if (provider && profiles?.some((p) => p.published.provider === provider.id && !list.includes(p.published.model)))
      return setError('Retain models assigned to published agent profiles.');
    if (method === 'none' && !['Custom', 'Ollama'].includes(type))
      return setError('Choose fixture, session or vault credentials for this provider.');
    const body: Schemas['ProviderInput'] = {
      name,
      type,
      endpoint: url.href,
      method,
      models: list.join(', '),
      ...(method === 'session' && text('key') ? { key: text('key') } : {}),
      ...(method === 'vault' ? { ref: text('ref').trim() } : {}),
    };
    setError(undefined);
    setPending(true);
    try {
      if (provider) await api.updateProvider({ providerId: provider.id }, body);
      else await api.createProvider({}, body);
      previewTests.clear();
      toast(SAVED);
      await refetch(['providers', 'profiles', 'activity']);
      onDone();
    } catch (err) {
      setError(errorMessage(err));
      setPending(false);
    }
  };

  return (
    <form className="ra-form" onSubmit={submit} onChange={() => setError(undefined)}>
      <FieldH label="Connection name">
        <Input name="name" defaultValue={provider?.name ?? ''} required maxLength={70} placeholder="Research team · OpenAI" />
      </FieldH>
      <FieldH label="Provider">
        <Select
          name="type"
          value={type}
          onChange={(e) => {
            const t = e.target.value as ProviderType;
            setType(t);
            setEndpoint(presets[t][1]);
            setModels(presets[t][0]);
          }}
        >
          <Opts options={Object.keys(presets)} />
        </Select>
      </FieldH>
      <FieldH label="API base URL">
        <Input name="endpoint" type="url" value={endpoint} required onChange={(e) => setEndpoint(e.target.value)} />
      </FieldH>
      <FieldH label="Credential method">
        <Select name="method" value={method} onChange={(e) => setMethod(e.target.value as Method)}>
          <Opts options={['fixture', 'session', 'vault', 'none']} />
        </Select>
      </FieldH>
      {method === 'session' ? (
        <FieldH label="Temporary demo API key" help="Held in server memory until restart. Enter a test value only.">
          <Input key="key" name="key" defaultValue="" type="password" autoComplete="off" placeholder="Session only" required={!sessionKeyLoaded(provider)} />
        </FieldH>
      ) : method === 'vault' ? (
        <FieldH label="Secret reference" help="A vault path. The secret itself is never entered or shown here.">
          <Input key="ref" name="ref" defaultValue={provider?.credential.startsWith('vault:') ? provider.credential : 'vault:workspace/'} required pattern="vault:.+" />
        </FieldH>
      ) : null}
      <FieldH label="Model catalog IDs" help="Comma-separated model identifiers for this connection.">
        <Input name="models" type="text" value={models} required placeholder="model-a, model-b" onChange={(e) => setModels(e.target.value)} />
      </FieldH>
      {error ? <Notice tone="loss">{error}</Notice> : null}
      <Actions>
        <Button onClick={onDone}>Cancel</Button>
        <Button type="submit" kind="primary" busy={pending}>
          Save connection
        </Button>
      </Actions>
    </form>
  );
}

function DisableForm({ provider, onDone }: { provider: Provider; onDone: () => void }) {
  const { refetch } = useStore();
  const [reason, setReason] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!reason.trim()) return setError('Enter a reason. It is recorded in the activity log.');
    setBusy(true);
    try {
      await api.disableProvider({ providerId: provider.id }, { reason: reason.trim() });
      toast('Provider disabled');
      await refetch(['providers', 'profiles', 'activity']);
      onDone();
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  };
  return (
    <form className="ra-form" onSubmit={submit} noValidate>
      <Notice tone="plan">
        Disabling {provider.name} stops new model calls through it. {provider.assigned_roles ? `${provider.assigned_roles} assigned role${provider.assigned_roles === 1 ? '' : 's'} will need another connection.` : 'No roles are assigned to it.'}
      </Notice>
      <FieldH label="Reason" error={error}>
        <Input name="reason" value={reason} required maxLength={200} aria-invalid={!!error} onChange={(e) => setReason(e.target.value)} />
      </FieldH>
      <Actions>
        <Button onClick={onDone}>Keep enabled</Button>
        <Button type="submit" kind="danger" busy={busy}>
          Disable provider
        </Button>
      </Actions>
    </form>
  );
}

function Capabilities({ provider }: { provider: Provider }) {
  const [model, setModel] = useState(provider.models[0] ?? '');
  const { data, error } = useLoad(() => api.getModelCapabilities({ providerId: provider.id, model }), [provider.id, model], !!model);
  const c = data?.model === model ? data : undefined;
  return (
    <div className="ra-sub">
      <FieldH label="Model">
        <Select value={model} onChange={(e) => setModel(e.target.value)} aria-label={'Model for capabilities of ' + provider.name}>
          <Opts options={provider.models} />
        </Select>
      </FieldH>
      {error && !c ? <Notice tone="loss">{error}</Notice> : null}
      {c ? (
        <Facts>
          <Fact l="Reasoning control">{c.reasoning.label}</Fact>
          <Fact l="Allowed values">{c.reasoning.allowed_values.length ? c.reasoning.allowed_values.join(', ') : c.reasoning.range ? `${c.reasoning.range.min ?? 0} to ${c.reasoning.range.max ?? '—'} tokens` : '—'}</Fact>
          <Fact l="Output tokens">{`${c.max_output_tokens.min ?? '—'} to ${c.max_output_tokens.max ?? '—'}`}</Fact>
          <Fact l="Temperature">{c.supports_temperature ? 'Supported' : 'Not supported'}</Fact>
          <Fact l="Structured output">{c.supports_structured_output ? 'Supported' : 'Not supported'}</Fact>
          <Fact l="Source revision">{c.source_revision}</Fact>
          {c.disabled_controls?.length ? (
            <Fact l="Unavailable controls">{c.disabled_controls.map((d) => d.control + (d.reason ? ' (' + d.reason + ')' : '')).join(', ')}</Fact>
          ) : null}
        </Facts>
      ) : error ? null : (
        <Skeleton lines={2} />
      )}
    </div>
  );
}

type Dlg = { kind: 'form'; provider?: Provider } | { kind: 'disable'; provider: Provider } | null;

export default function ProvidersScreen() {
  const { providers, refetch, errors } = useStore();
  const [dialog, setDialog] = useState<Dlg>(null);
  const [busy, setBusy] = useState<string>();
  const [caps, setCaps] = useState<string>();

  const probe = async (p: Provider) => {
    if (p.credential === 'session' && !sessionKeyLoaded(p)) {
      setDialog({ kind: 'form', provider: p });
      return toast('Re-enter a session demo key first.');
    }
    setBusy('probe:' + p.id);
    try {
      await api.probeProvider({ providerId: p.id });
      toast('Fixture configuration check passed');
      await refetch(['providers', 'activity']);
    } catch (error) {
      toastError(error);
    } finally {
      setBusy(undefined);
    }
  };
  const enable = async (p: Provider) => {
    setBusy('enable:' + p.id);
    try {
      await api.enableProvider({ providerId: p.id });
      toast('Provider enabled');
      await refetch(['providers', 'activity']);
    } catch (error) {
      toastError(error);
    } finally {
      setBusy(undefined);
    }
  };
  const close = () => setDialog(null);

  return (
    <div className="ra-page">
      <PageHead
        title="Providers & API"
        lede="Manage model endpoints and credential references used by the harness."
        actions={
          <Button kind="primary" onClick={() => setDialog({ kind: 'form' })}>
            Add provider
          </Button>
        }
      />
      <Notice>
        Connections are stored by the local desk. Use a vault reference or a temporary session key held in server memory. Connection checks validate the fixture configuration offline.
      </Notice>
      {providers ? (
        providers.length ? (
          <ul className="ra-list">
            {providers.map((p) => {
              const h = health(p);
              return (
                <li key={p.id} className="ra-item">
                  <div className="ra-item-head">
                    <div>
                      <h2>{p.name}</h2>
                      <small>{p.type}</small>
                    </div>
                    <div className="ra-pills">
                      <Pill tone={h.tone}>{h.text}</Pill>
                    </div>
                  </div>
                  <Facts>
                    <Fact l="Model catalog">{p.models.length + (p.models.length === 1 ? ' model' : ' models')}</Fact>
                    <Fact l="Assigned roles">{p.assigned_roles}</Fact>
                    <Fact l="Credential">{p.credential_label}</Fact>
                    <Fact l="Endpoint">{p.endpoint}</Fact>
                    {p.last_check ? (
                      <Fact l="Last check">
                        {p.last_check.status === 'passed' ? 'Passed' : p.last_check.status === 'failed' ? 'Failed' : 'Queued'} · <Money value={p.last_check.cost_usd} />
                      </Fact>
                    ) : null}
                    {p.disabled_at ? <Fact l="Disabled">{p.disabled_reason || 'No reason recorded'}</Fact> : null}
                  </Facts>
                  <div className="d-actions">
                    <Button onClick={() => setDialog({ kind: 'form', provider: p })} aria-label={'Edit connection ' + p.name}>
                      Edit connection
                    </Button>
                    <Button onClick={() => void probe(p)} busy={busy === 'probe:' + p.id} aria-label={'Check fixture for ' + p.name} disabled={!!p.disabled_at}>
                      Check fixture
                    </Button>
                    <Button onClick={() => setCaps(caps === p.id ? undefined : p.id)} aria-expanded={caps === p.id} aria-label={'Model capabilities for ' + p.name}>
                      Capabilities
                    </Button>
                    {p.disabled_at ? (
                      <Button onClick={() => void enable(p)} busy={busy === 'enable:' + p.id} aria-label={'Enable ' + p.name}>
                        Enable
                      </Button>
                    ) : (
                      <Button kind="danger" onClick={() => setDialog({ kind: 'disable', provider: p })} aria-label={'Disable ' + p.name}>
                        Disable
                      </Button>
                    )}
                  </div>
                  {caps === p.id ? <Capabilities provider={p} /> : null}
                </li>
              );
            })}
          </ul>
        ) : (
          <Empty>
            No provider connections yet. Add one so agent roles can be assigned a model.
            <div style={{ marginTop: 'var(--s-3)' }}>
              <Button kind="primary" onClick={() => setDialog({ kind: 'form' })}>
                Add provider
              </Button>
            </div>
          </Empty>
        )
      ) : (
        <Waiting error={errors?.providers} />
      )}
      <Dialog open={dialog?.kind === 'form'} title={dialog?.kind === 'form' && dialog.provider ? 'Edit provider connection' : 'Add provider connection'} onClose={close}>
        {dialog?.kind === 'form' ? <ProviderForm key={dialog.provider?.id ?? 'new'} provider={dialog.provider} onDone={close} /> : null}
      </Dialog>
      <Dialog open={dialog?.kind === 'disable'} title="Disable provider" onClose={close}>
        {dialog?.kind === 'disable' ? <DisableForm provider={dialog.provider} onDone={close} /> : null}
      </Dialog>
    </div>
  );
}
