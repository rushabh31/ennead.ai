/** Prototype `studio` role form: `reasoning`, `readProfile`, the `profileForm` change and submit handlers. */
import { useRef, useState, type FormEvent } from 'react';
import { previewTests } from '../../room/uiState';
import { toast } from '../../shell/toast';
import { Field, Input, Select } from '../../ui/primitives';
import { toastError } from '../common';
import { refetchRouting, useAgentsStore, writes } from './data';
import {
  decimalLess, presetReasoning, providerReady, signature, useReasoning, fieldsOf,
  type Profile, type ProfileInput, type Provider,
} from './rules';

/** Mock `reasoning(type, val)`: the control follows the provider type (and the model's own capability). */
function ReasoningField({ provider, model, value }: { provider: Provider; model: string; value: string }) {
  const control = useReasoning(provider, model);
  if (control.kind === 'tokens')
    return (
      <Field label={control.label}>
        <Input
          name="reason"
          value={value === 'default' ? 512 : value}
          type="number"
          min={control.range?.min ?? 0}
          max={control.range?.max ?? 32768}
          required
        />
      </Field>
    );
  const options = control.values.length ? control.values : presetReasoning(provider.type).values;
  return (
    <Field label={control.label} help={control.kind === 'none' ? 'No additional control for this provider.' : undefined}>
      <Select key={options.join()} name="reason" options={options} value={control.kind === 'none' ? 'default' : value} />
    </Field>
  );
}

function readProfile(form: HTMLFormElement): ProfileInput {
  const d = new FormData(form);
  const text = (k: string) => String(d.get(k) ?? '');
  const number = (k: string) => Number(d.get(k));
  return {
    rounds: number('rounds'),
    retries: number('retries'),
    context: number('context'),
    memory: text('memory') as ProfileInput['memory'],
    provider: text('provider'),
    model: text('model'),
    reason: text('reason'),
    output: number('output'),
    cap: text('cap').trim(),
    day: text('day').trim(),
    timeout: number('timeout'),
    prompt: text('prompt').trim(),
    fallback: text('fallback'),
    tools: d.getAll('tools').map(String),
  };
}

export function ProfileForm({ profile, providers }: { profile: Profile; providers: Provider[] }) {
  const { refetch } = useAgentsStore();
  const cfg = fieldsOf(profile.draft ?? profile.published);
  const saved = providers.find((p) => p.id === cfg.provider) ?? providers[0]!;
  const [providerId, setProviderId] = useState(saved.id);
  const [changed, setChanged] = useState(false);
  const [dirty, setDirty] = useState(false);
  const [, setChecked] = useState(0);
  const pending = useRef(false);
  const provider = providers.find((p) => p.id === providerId) ?? saved;
  const model = changed ? provider.models[0]! : cfg.model;

  const edited = () => {
    previewTests.delete(profile.index);
    setDirty(true);
  };

  const submit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (pending.current) return;
    const intent = (e.nativeEvent as SubmitEvent).submitter?.getAttribute('value') ?? 'save';
    const input = readProfile(e.currentTarget);
    const chosen = providers.find((p) => p.id === input.provider);
    if (!input.prompt || !input.tools.length || decimalLess(input.day, input.cap))
      return toast('Add instructions and a tool. The daily budget must cover one call.');
    const sig = signature(input);
    const tested = previewTests.get(profile.index);
    const digest =
      tested?.signature === sig
        ? tested.digest
        : profile.draft_tested && profile.draft && signature(fieldsOf(profile.draft)) === sig
          ? profile.draft.digest
          : undefined;
    if (intent === 'publish' && (!providerReady(chosen) || !chosen!.models.includes(input.model) || !digest))
      return toast('Test this draft with a verified provider before publishing.');
    const fallback = providers.find((p) => p.id === input.fallback);
    if (intent === 'test' && (!providerReady(chosen) || (input.fallback && !providerReady(fallback))))
      return toast('Check the selected provider and fallback first.');

    pending.current = true;
    try {
      if (intent === 'publish') {
        await writes.publish(profile.profile_id, digest!);
        previewTests.delete(profile.index);
        toast('Profile published for future runs');
      } else if (intent === 'test') {
        const result = await writes.testDraft(profile.profile_id, input);
        if (result.passed) {
          previewTests.set(profile.index, { signature: sig, digest: result.draft_digest });
          toast('Fixture passed · schema, route, tools and budget validated');
        } else if (result.check?.status === 'queued') toast('Metered draft test queued');
        else toast(result.checks.find((c) => !c.ok)?.message ?? 'Fixture validation failed.');
      } else {
        await writes.saveDraft(profile.profile_id, input);
        toast('Draft saved');
      }
      setDirty(false);
      setChecked((n) => n + 1);
      await refetchRouting(refetch);
    } catch (error) {
      toastError(error);
    } finally {
      pending.current = false;
    }
  };

  const state = dirty
    ? 'Unsaved edits. Test this configuration before publishing.'
    : previewTests.has(profile.index) || profile.draft_tested
      ? 'Fixture passed for the last tested draft.'
      : profile.draft
        ? 'Draft saved.'
        : 'Published revision ' + profile.published.rev + '.';

  return (
    <form className="pad" id="profileForm" onSubmit={submit} onInput={edited} onChange={edited}>
      <p className="muted" style={{ margin: '0 0 14px', fontSize: 13 }}>
        {profile.duty}
      </p>
      <div className="cols">
        <Field label="Provider connection">
          <Select
            name="provider"
            options={providers.map((v) => [v.id, v.name] as const)}
            value={saved.id}
            onChange={(e) => {
              setProviderId(e.target.value);
              setChanged(true);
            }}
          />
        </Field>
        <Field label="Model">
          <Select key={provider.id} name="model" options={provider.models} value={model} />
        </Field>
      </div>
      <div className="cols" id="reasonFields">
        <ReasoningField key={provider.id} provider={provider} model={model} value={changed ? 'default' : cfg.reason} />
        <Field label="Maximum output tokens">
          <Input name="output" value={cfg.output} type="number" required min="64" max="65536" />
        </Field>
      </div>
      <div className="cols">
        <Field label="Maximum cost per call · USD">
          <Input name="cap" value={cfg.cap} type="number" step="0.01" min="0.01" required />
        </Field>
        <Field label="Daily spend ceiling · USD">
          <Input name="day" value={cfg.day} type="number" step="0.01" min="0.01" required />
        </Field>
        <Field label="Timeout · seconds">
          <Input name="timeout" value={cfg.timeout} type="number" min="1" max="180" required />
        </Field>
        <Field label="Fallback connection">
          <Select
            key={provider.id}
            name="fallback"
            options={[['', 'No fallback'] as const, ...providers.filter((v) => v.id !== provider.id).map((v) => [v.id, v.name] as const)]}
            value={changed ? '' : cfg.fallback}
          />
        </Field>
      </div>
      <details style={{ marginBottom: 14 }}>
        <summary>Advanced harness controls</summary>
        <div className="cols" style={{ marginTop: 12 }}>
          <Field label="Maximum research rounds">
            <Input name="rounds" value={cfg.rounds ?? 2} type="number" required min="1" max="8" />
          </Field>
          <Field label="Retry limit">
            <Input name="retries" value={cfg.retries ?? 1} type="number" required min="0" max="4" />
          </Field>
          <Field label="Context budget · input tokens">
            <Input name="context" value={cfg.context ?? 8192} type="number" required min="512" max="262144" />
          </Field>
          <Field label="Memory scope">
            <Select
              name="memory"
              options={['Run evidence', 'Run and mandate', 'Run, mandate and approved episodes']}
              value={cfg.memory || 'Run and mandate'}
            />
          </Field>
        </div>
      </details>
      <Field label="Role instructions">
        <textarea name="prompt" required maxLength={3500} defaultValue={cfg.prompt} />
      </Field>
      <fieldset>
        <legend>Permitted tools</legend>
        {profile.allowed_tools.map((t) => (
          <label className="check" key={t}>
            <input type="checkbox" name="tools" value={t} defaultChecked={cfg.tools.includes(t)} />
            <span className="mono" style={{ fontSize: 13 }}>
              {t}
            </span>
          </label>
        ))}
      </fieldset>
      <div className="formactions">
        <button className="btn" name="intent" value="save">
          Save draft
        </button>
        <button className="btn" name="intent" value="test">
          Test fixture
        </button>
        <button className="btn primary" name="intent" value="publish">
          Publish profile
        </button>
      </div>
      <p className="muted" role="status" id="profileState" style={{ fontSize: 13, margin: '10px 0 0' }}>
        {state}
      </p>
    </form>
  );
}
