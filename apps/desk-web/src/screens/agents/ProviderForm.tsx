/** Prototype `providerForm`, `credentialField` and the `providerForm` submit. */
import { useRef, useState, type FormEvent } from 'react';
import { api, type Schemas } from '../../api/client';
import { previewTests } from '../../room/uiState';
import { closeDialog, openDialog } from '../../shell/dialog';
import { toast } from '../../shell/toast';
import { useLoad } from '../../state/hooks';
import { useStore } from '../../state/store';
import { Field, Input, Select } from '../../ui/primitives';
import { SAVED, toastError } from '../common';
import { presets, sessionKeyLoaded, type ProviderType } from './rules';

type Provider = Schemas['Provider'];
type Method = Schemas['ProviderInput']['method'];

export function openProviderForm(provider?: Provider): void {
  openDialog(
    provider ? 'Edit provider connection' : 'Add provider connection',
    <ProviderForm provider={provider} />,
  );
}

const methodOf = (p: Provider | undefined): Method =>
  !p
    ? 'fixture'
    : p.credential === 'session' || p.credential === 'fixture' || p.credential === 'none'
      ? p.credential
      : 'vault';

function ProviderForm({ provider }: { provider?: Provider }) {
  const { profiles, refetch } = useStore();
  // the guard below needs the published profiles
  useLoad(['profiles']);
  const [method, setMethod] = useState<Method>(methodOf(provider));
  const endpoint = useRef<HTMLInputElement>(null);
  const models = useRef<HTMLInputElement>(null);
  const [pending, setPending] = useState(false);
  const type = provider?.type ?? 'OpenAI';

  const submit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const d = new FormData(e.currentTarget);
    const text = (k: string) => String(d.get(k) ?? '');
    const list = [...new Set(text('models').split(',').map((s) => s.trim()).filter(Boolean))];
    const name = text('name').trim();
    if (!list.length || !name) return toast('Enter a name and at least one model identifier.');
    let url: URL;
    try {
      url = new URL(text('endpoint'));
    } catch {
      return toast('Enter a valid endpoint URL.');
    }
    if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password || url.search || url.hash)
      return toast('Use an HTTP(S) base URL without embedded credentials or query parameters.');
    if (provider && profiles?.some((p) => p.published.provider === provider.id && !list.includes(p.published.model)))
      return toast('Keep models that published agent profiles use.');
    const chosenType = text('type') as ProviderType;
    if (method === 'none' && !['Custom', 'Ollama'].includes(chosenType))
      return toast('Choose fixture, session or vault credentials for this provider.');
    const body: Schemas['ProviderInput'] = {
      name,
      type: chosenType,
      endpoint: url.href,
      method,
      models: list.join(', '),
      ...(method === 'session' && text('key') ? { key: text('key') } : {}),
      ...(method === 'vault' ? { ref: text('ref').trim() } : {}),
    };
    setPending(true);
    try {
      if (provider) await api.updateProvider({ providerId: provider.id }, body);
      else await api.createProvider({}, body);
      previewTests.clear();
      closeDialog();
      toast(SAVED);
      await refetch(['providers', 'profiles', 'activity']);
    } catch (error) {
      toastError(error);
      setPending(false);
    }
  };

  return (
    <form id="providerForm" data-id={provider?.id ?? ''} onSubmit={submit}>
      <Field label="Connection name">
        <Input name="name" value={provider?.name ?? ''} required maxLength={70} placeholder="Research team · OpenAI" />
      </Field>
      <Field label="Provider">
        <Select
          name="type"
          options={Object.keys(presets)}
          value={type}
          onChange={(e) => {
            const [model, url] = presets[e.target.value as ProviderType];
            endpoint.current!.value = url;
            models.current!.value = model;
          }}
        />
      </Field>
      <Field label="API base URL">
        <input name="endpoint" type="url" defaultValue={provider?.endpoint ?? presets.OpenAI[1]} required ref={endpoint} />
      </Field>
      <Field label="Credential method">
        <Select
          name="method"
          options={['fixture', 'session', 'vault', 'none']}
          value={method}
          onChange={(e) => setMethod(e.target.value as Method)}
        />
      </Field>
      <div id="credField">
        {method === 'session' ? (
          <Field label="Temporary demo API key" help="Held in server memory until restart. Enter a test value only.">
            <Input
              key="key"
              name="key"
              value=""
              type="password"
              autoComplete="off"
              placeholder="Session only"
              required={!sessionKeyLoaded(provider)}
            />
          </Field>
        ) : method === 'vault' ? (
          <Field label="Secret reference">
            <Input
              key="ref"
              name="ref"
              value={provider?.credential.startsWith('vault:') ? provider.credential : 'vault:workspace/'}
              required
              pattern="vault:.+"
            />
          </Field>
        ) : null}
      </div>
      <Field label="Model catalog IDs" help="Comma-separated model identifiers for this connection.">
        <input
          name="models"
          type="text"
          defaultValue={provider?.models.join(', ') ?? ''}
          required
          placeholder="model-a, model-b"
          ref={models}
        />
      </Field>
      <button type="submit" className="btn primary" disabled={pending}>
        Save connection
      </button>
    </form>
  );
}
