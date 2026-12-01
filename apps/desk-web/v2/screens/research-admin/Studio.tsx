/** Agent Studio: per-role model profiles. Draft, test on fixture evidence, publish, revoke. */
import { useRef, useState, type FormEvent } from 'react';
import { api, type Schemas } from '../../../src/api/client';
import { previewTests, setUi, useUi } from '../../../src/room/uiState';
import { presets, providerReady, type ControlKind } from '../../../src/screens/f2/providerRules';
import { toast } from '../../../src/shell/toast';
import { useStore } from '../../../src/state/store';
import { Actions, Button, Dialog, Empty, Field, Input, LinkButton, Money, Notice, PageHead, Panel, Pill, Row, Select, Skeleton, TextArea } from '../../design/primitives';
import { FieldH, Opts, Waiting, toastError, useLoad } from './shared';

type Profile = Schemas['RoleProfile'];
type ProfileInput = Schemas['ProfileInput'];
type Provider = Schemas['Provider'];
type Capability = Schemas['ModelCapabilities']['reasoning'];
type TestResult = Schemas['ProfileTestResult'];

const LABELS: Record<ControlKind, Capability['label']> = {
  effort: 'Reasoning effort',
  adaptive: 'Adaptive thinking effort',
  tokens: 'Thinking budget · tokens',
  toggle: 'Thinking mode',
  none: 'Reasoning control',
};

const VALUES: Record<ControlKind, string[]> = {
  effort: ['default', 'low', 'medium', 'high'],
  adaptive: ['default', 'low', 'medium', 'high'],
  tokens: [],
  toggle: ['default', 'enabled', 'disabled'],
  none: ['default'],
};

/** The control the server reports for this model; the provider preset until it answers. */
function Reasoning({ provider, model, value }: { provider: Provider; model: string; value: string }) {
  const loaded = useLoad(() => api.getModelCapabilities({ providerId: provider.id, model }), [provider.id, model]);
  const reported = loaded.data?.model === model ? loaded.data.reasoning : undefined;
  const kind = reported?.kind ?? presets[provider.type][2];
  const label = reported?.label ?? LABELS[kind];
  if (kind === 'tokens')
    return (
      <FieldH label={label}>
        <Input
          name="reason"
          defaultValue={value === 'default' ? 512 : value}
          type="number"
          min={reported?.range?.min ?? 0}
          max={reported?.range?.max ?? 32768}
          required
        />
      </FieldH>
    );
  const options = reported?.allowed_values ?? VALUES[kind];
  return (
    <FieldH label={label} help={kind === 'none' ? 'No additional control in this fixture.' : undefined}>
      <Select key={options.join()} name="reason" defaultValue={kind === 'none' ? 'default' : value}>
        <Opts options={options} />
      </Select>
    </FieldH>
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
    cap: String(number('cap')),
    day: String(number('day')),
    timeout: number('timeout'),
    prompt: text('prompt').trim(),
    fallback: text('fallback'),
    tools: d.getAll('tools').map(String),
  };
}

/** Field order and number formatting independent identity of a configuration. */
const signature = (c: ProfileInput) =>
  JSON.stringify([
    c.provider, c.model, c.reason, c.output, Number(c.cap), Number(c.day), c.timeout, c.prompt, c.fallback,
    [...c.tools].sort(), c.rounds, c.retries, c.context, c.memory,
  ]);

type Word = { text: string; color: string };
/** Board word from the real fields: revoked, draft (tested or not), published. */
function statusWord(p: Profile): Word {
  if (p.published.status === 'revoked') return { text: 'Revoked', color: 'var(--loss)' };
  if (p.draft) return { text: p.draft_tested || previewTests.has(p.index) ? 'Draft tested' : 'Draft', color: 'var(--plan)' };
  return { text: 'Published', color: 'var(--live)' };
}

function RevokeDialog({ profile, onClose }: { profile: Profile; onClose: (done: boolean) => void }) {
  const [reason, setReason] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!reason.trim()) return setError('Enter a reason. It is recorded in the activity log.');
    setBusy(true);
    try {
      await api.revokeModelProfile({ profileId: profile.profile_id }, { reason: reason.trim() });
      toast('Profile revoked');
      onClose(true);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setBusy(false);
    }
  };
  return (
    <form className="ra-form" onSubmit={submit} noValidate>
      <Notice tone="plan">
        Revoking withdraws revision {profile.published.rev} of {profile.name} from future runs. Runs already started are not changed.
      </Notice>
      <FieldH label="Reason" error={error}>
        <TextArea name="reason" value={reason} maxLength={300} required aria-invalid={!!error} onChange={(e) => setReason(e.target.value)} />
      </FieldH>
      <Actions>
        <Button onClick={() => onClose(false)}>Keep published</Button>
        <Button kind="danger" type="submit" busy={busy}>
          Revoke profile
        </Button>
      </Actions>
    </form>
  );
}

function ProfileForm({ profile, providers }: { profile: Profile; providers: Provider[] }) {
  const { refetch } = useStore();
  const cfg = profile.draft ?? profile.published;
  const saved = providers.find((p) => p.id === cfg.provider) ?? providers[0]!;
  const [providerId, setProviderId] = useState(saved.id);
  const [changed, setChanged] = useState(false);
  const [dirty, setDirty] = useState(false);
  const [, setChecked] = useState(0);
  const [busy, setBusy] = useState<string>();
  const [error, setError] = useState<string>();
  const [result, setResult] = useState<TestResult>();
  const [revoking, setRevoking] = useState(false);
  const pending = useRef(false);
  const provider = providers.find((p) => p.id === providerId) ?? saved;
  const model = changed ? provider.models[0]! : cfg.model;
  const revoked = profile.published.status === 'revoked';

  const edited = () => {
    previewTests.delete(profile.index);
    setDirty(true);
    setError(undefined);
  };

  const submit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (pending.current) return;
    const intent = (e.nativeEvent as SubmitEvent).submitter?.getAttribute('value') ?? 'save';
    const input = readProfile(e.currentTarget);
    const chosen = providers.find((p) => p.id === input.provider);
    if (!input.prompt || !input.tools.length || Number(input.day) < Number(input.cap))
      return setError('Add instructions and a tool. Daily budget must cover one call.');
    const sig = signature(input);
    const tested = previewTests.get(profile.index);
    const digest =
      tested?.signature === sig
        ? tested.digest
        : profile.draft_tested && profile.draft && signature(profile.draft) === sig
          ? profile.draft.digest
          : undefined;
    if (intent === 'publish' && (!providerReady(chosen) || !chosen!.models.includes(input.model) || !digest))
      return setError('Test this draft with a verified provider before publishing.');
    const fallback = providers.find((p) => p.id === input.fallback);
    if (intent === 'test' && (!providerReady(chosen) || (input.fallback && !providerReady(fallback))))
      return setError('Check the selected provider and fallback fixture first.');

    setError(undefined);
    pending.current = true;
    setBusy(intent);
    const params = { profileId: profile.profile_id };
    try {
      if (intent === 'publish') {
        await api.publishProfile(params, { draft_digest: digest! });
        previewTests.delete(profile.index);
        setResult(undefined);
        toast('Profile published for future runs');
      } else if (intent === 'test') {
        const r = await api.testProfileDraft(params, input);
        setResult(r);
        if (r.passed) {
          previewTests.set(profile.index, { signature: sig, digest: r.draft_digest });
          toast('Fixture passed · schema, route, tools and budget validated');
        } else toast(r.checks.find((c) => !c.ok)?.message ?? 'Fixture validation failed.');
      } else {
        await api.saveProfileDraft(params, input);
        toast('Draft saved');
      }
      setDirty(false);
      setChecked((n) => n + 1);
      await refetch(['profiles', 'providers', 'activity']);
    } catch (err) {
      toastError(err);
    } finally {
      pending.current = false;
      setBusy(undefined);
    }
  };

  const state = dirty
    ? 'Unsaved edits. Test this configuration before publishing.'
    : previewTests.has(profile.index) || profile.draft_tested
      ? 'Fixture passed for the last tested draft.'
      : profile.draft
        ? 'Draft saved locally.'
        : 'Published revision ' + profile.published.rev + '.';

  return (
    <>
    <form className="ra-form" onSubmit={submit} onInput={edited} onChange={edited}>
      <p style={{ color: 'var(--ink-2)', maxWidth: '70ch' }}>{profile.duty}</p>
      {revoked ? (
        <Notice tone="loss">Revision {profile.published.rev} is revoked and cannot start new runs. Publish a tested draft to replace it.</Notice>
      ) : null}
      <div className="ra-cols">
        <FieldH label="Provider connection">
          <Select
            name="provider"
            defaultValue={saved.id}
            onChange={(e) => {
              setProviderId(e.target.value);
              setChanged(true);
            }}
          >
            <Opts options={providers.map((v) => [v.id, v.name] as const)} />
          </Select>
        </FieldH>
        <FieldH label="Model">
          <Select key={provider.id} name="model" defaultValue={model}>
            <Opts options={provider.models} />
          </Select>
        </FieldH>
        <Reasoning key={provider.id} provider={provider} model={model} value={changed ? 'default' : cfg.reason} />
        <FieldH label="Maximum output tokens">
          <Input name="output" defaultValue={cfg.output} type="number" required min="64" max="65536" />
        </FieldH>
      </div>
      <div className="ra-cols">
        <FieldH label="Maximum cost / call · USD">
          <Input name="cap" defaultValue={Number(cfg.cap)} type="number" step="0.01" min="0.01" required />
        </FieldH>
        <FieldH label="Daily spend ceiling · USD">
          <Input name="day" defaultValue={Number(cfg.day)} type="number" step="0.01" min="0.01" required />
        </FieldH>
        <FieldH label="Timeout · seconds">
          <Input name="timeout" defaultValue={cfg.timeout} type="number" min="1" max="180" required />
        </FieldH>
        <FieldH label="Fallback connection">
          <Select key={provider.id} name="fallback" defaultValue={changed ? '' : cfg.fallback}>
            <Opts options={[['', 'No fallback'] as const, ...providers.filter((v) => v.id !== provider.id).map((v) => [v.id, v.name] as const)]} />
          </Select>
        </FieldH>
      </div>
      <details>
        <summary>Advanced harness controls</summary>
        <div className="ra-cols">
          <FieldH label="Maximum research rounds">
            <Input name="rounds" defaultValue={cfg.rounds ?? 2} type="number" required min="1" max="8" />
          </FieldH>
          <FieldH label="Retry limit">
            <Input name="retries" defaultValue={cfg.retries ?? 1} type="number" required min="0" max="4" />
          </FieldH>
          <FieldH label="Context budget · input tokens">
            <Input name="context" defaultValue={cfg.context ?? 8192} type="number" required min="512" max="262144" />
          </FieldH>
          <FieldH label="Memory scope">
            <Select name="memory" defaultValue={cfg.memory || 'Run and mandate'}>
              <Opts options={['Run evidence', 'Run and mandate', 'Run, mandate and approved episodes']} />
            </Select>
          </FieldH>
        </div>
      </details>
      <FieldH label="Role instructions">
        <TextArea name="prompt" required maxLength={3500} defaultValue={cfg.prompt} rows={6} />
      </FieldH>
      <fieldset>
        <legend>Permitted tools</legend>
        {profile.allowed_tools.map((t) => (
          <label className="ra-check" key={t}>
            <input type="checkbox" name="tools" value={t} defaultChecked={cfg.tools.includes(t)} />
            {t}
          </label>
        ))}
      </fieldset>
      {error ? <Notice tone="loss">{error}</Notice> : null}
      <p role="status" style={{ color: 'var(--ink-2)' }}>
        {state}
      </p>
      <Actions>
        {!revoked ? (
          <Button type="button" kind="danger" onClick={() => setRevoking(true)} disabled={!!busy} style={{ marginRight: 'auto' }}>
            Revoke published
          </Button>
        ) : null}
        <Button type="submit" name="intent" value="save" busy={busy === 'save'} disabled={!!busy}>
          Save draft
        </Button>
        <Button type="submit" name="intent" value="test" busy={busy === 'test'} disabled={!!busy}>
          Test fixture
        </Button>
        <Button type="submit" kind="primary" name="intent" value="publish" busy={busy === 'publish'} disabled={!!busy}>
          Publish profile
        </Button>
      </Actions>
      {result ? (
        <section className="ra-sub" aria-label="Last fixture test">
          <Row l="Fixture result" r={<Pill tone={result.passed ? 'live' : 'loss'}>{result.passed ? 'Passed' : 'Failed'}</Pill>} />
          <ul className="ra-checks">
            {result.checks.map((c) => (
              <li key={c.name}>
                <b data-ok={c.ok}>{c.ok ? 'Pass' : 'Fail'}</b>
                <span>
                  {c.name}
                  {c.message ? ' · ' + c.message : ''}
                </span>
              </li>
            ))}
          </ul>
          <Row l="Projected maximum cost" r={<Money value={result.projected_max_cost} />} />
          <Row l="Probe cost" r={<Money value={result.probe_cost} />} />
        </section>
      ) : null}
    </form>
    <Dialog open={revoking} title={'Revoke ' + profile.name} onClose={() => setRevoking(false)}>
      <RevokeDialog
        profile={profile}
        onClose={(done) => {
          setRevoking(false);
          if (done) void refetch(['profiles', 'activity']);
        }}
      />
    </Dialog>
    </>
  );
}

export default function StudioScreen() {
  const { providers, profiles, errors } = useStore();
  const { agent } = useUi();
  const ordered = [...(profiles ?? [])].sort((a, b) => a.index - b.index);
  const profile = ordered.find((p) => p.index === agent) ?? ordered[0];
  const ready = !!profile && !!providers?.length;
  const typeOf = (p: Profile) => providers?.find((v) => v.id === p.published.provider)?.type || 'Unassigned';

  return (
    <div className="ra-page">
      <PageHead
        title="Agent Studio"
        lede="Configure each role independently, test on fixture evidence, then publish."
        actions={<LinkButton href="#providers">Provider connections</LinkButton>}
      />
      <div className="ra-split">
        <div>
          <div className="ra-role-select">
            <Field label="Harness role">
              <Select name="mobileRole" value={profile?.index ?? agent} onChange={(e) => setUi({ agent: Number(e.target.value) })}>
                {ordered.map((p) => (
                  <option key={p.index} value={p.index}>
                    {p.name}
                  </option>
                ))}
              </Select>
            </Field>
          </div>
          <div className="ra-role-list">
            <Panel title="Harness roles" flush>
              {profiles ? (
                <ul className="ra-roles">
                  {ordered.map((p) => {
                    const w = statusWord(p);
                    return (
                      <li key={p.index}>
                        <button type="button" aria-current={p.index === (profile?.index ?? agent)} onClick={() => setUi({ agent: p.index })}>
                          <b>{p.name}</b>
                          <small>{typeOf(p) + ' · v' + p.published.rev + (p.draft ? ' · Draft' : '')}</small>
                          <span className="ra-word" style={{ color: w.color }}>
                            {w.text}
                          </span>
                        </button>
                      </li>
                    );
                  })}
                </ul>
              ) : (
                <div style={{ padding: 'var(--s-4)' }}>{errors?.profiles ? <Notice tone="loss">{errors.profiles}</Notice> : <Skeleton lines={5} />}</div>
              )}
            </Panel>
          </div>
        </div>
        <div>
          {ready ? (
            <Panel
              title={profile.name}
              actions={
                <Pill tone={profile.published.status === 'revoked' ? 'loss' : profile.draft ? 'plan' : 'live'}>
                  {profile.published.status === 'revoked' ? 'Revoked' : profile.draft ? 'Draft' : 'Published'}
                </Pill>
              }
            >
              {/* remount when the stored configuration changes, so the fields show it */}
              <ProfileForm
                key={profile.index + ':' + profile.published.status + ':' + signature(profile.draft ?? profile.published)}
                profile={profile}
                providers={providers}
              />
            </Panel>
          ) : (
            <Panel title="Role profile">
              {profiles && providers ? (
                <Empty>
                  No provider connections. Add one under Providers & API, then return here to assign a model to each role.
                  <div style={{ marginTop: 'var(--s-3)' }}>
                    <LinkButton href="#providers" kind="primary">
                      Add a provider
                    </LinkButton>
                  </div>
                </Empty>
              ) : (
                <Waiting error={errors?.profiles ?? errors?.providers} />
              )}
            </Panel>
          )}
        </div>
      </div>
    </div>
  );
}
