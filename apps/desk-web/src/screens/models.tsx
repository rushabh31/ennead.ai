/** Prototype `models` and `modelClick`: one model per agent, staged, then published together. */
import { useEffect, useRef, useState, type CSSProperties } from 'react';
import { go } from '../routes';
import { setUi } from '../room/uiState';
import { toast } from '../shell/toast';
import { moneyStr } from '../ui/format';
import { useTheme } from '../theme/theme';
import { AGlyph, Btn, Head, LinkTo, Pill, agentColor } from '../ui/primitives';
import { costLevel, traitsOf, useRouting, refetchRouting, writes, type ModelCatalogEntry } from './agents/data';
import { fieldsOf, signature, useReasoning, type Profile, type Provider } from './agents/rules';
import { toastError, waiting } from './common';

const SPEED = ['', 'slow', 'steady', 'steady', 'quick', 'instant'];

const Pips = ({ v }: { v: number }) => (
  <span className="pips">
    {[1, 2, 3, 4, 5].map((x) => (
      <i key={x} className={x <= v ? 'f' : ''} />
    ))}
  </span>
);

function AgentCard({
  profile,
  providers,
  catalog,
  onModel,
  onReason,
  focus,
  epoch,
}: {
  profile: Profile;
  providers: Provider[];
  catalog: ModelCatalogEntry[];
  onModel: (p: Profile, value: string) => void;
  onReason: (p: Profile, reason: string) => void;
  focus: string | null;
  epoch: number;
}) {
  const i = profile.index;
  const cfg = profile.draft ?? profile.published;
  const provider = providers.find((p) => p.id === cfg.provider);
  const trait = traitsOf(catalog, provider, cfg.model);
  const control = useReasoning(provider, cfg.model);
  const dirty = !!profile.draft;
  const { theme } = useTheme();
  const select = useRef<HTMLSelectElement>(null);
  useEffect(() => {
    if (focus === 'm-' + i) select.current?.focus({ preventScroll: true });
  }, [focus, epoch, cfg.model]);
  const opts = control.kind === 'effort' || control.kind === 'adaptive' || control.kind === 'toggle' ? control.values : null;
  const tier = trait?.tier ?? 'Custom';
  const depth = trait?.depth ?? 3;
  const speed = trait?.speed ?? 3;
  const cost = trait?.cost_per_call ?? null;
  return (
    <article className={'mcard ' + (dirty ? 'dirty' : '')} style={{ '--c': agentColor(i, theme) } as CSSProperties}>
      <div className="listrow">
        <AGlyph role={i} cls="lg" />
        <div style={{ minWidth: 0 }}>
          <h3>{profile.name}</h3>
          <p className="duty">{profile.duty}</p>
        </div>
      </div>
      <label className="sr" htmlFor={'m-' + i}>
        {'Model for ' + profile.name}
      </label>
      <select
        id={'m-' + i}
        data-model={i}
        ref={select}
        key={cfg.provider + '|' + cfg.model + ':' + epoch}
        defaultValue={cfg.provider + '|' + cfg.model}
        onChange={(e) => onModel(profile, e.target.value)}
      >
        {providers.map((pp) => (
          <optgroup key={pp.id} label={pp.name + (pp.verified ? '' : ' · untested')}>
            {pp.models.map((m) => (
              <option key={m} value={pp.id + '|' + m}>
                {m + ' · ' + (traitsOf(catalog, pp, m)?.tier ?? 'Custom')}
              </option>
            ))}
          </optgroup>
        ))}
      </select>
      <div className="trait">
        <span>Reasoning</span>
        <Pips v={depth} />
        <b>{tier}</b>
      </div>
      <div className="trait">
        <span>Speed</span>
        <Pips v={speed} />
        <b>{SPEED[speed]}</b>
      </div>
      <div className="trait">
        <span>Cost</span>
        <Pips v={costLevel(trait)} />
        <b>{cost === null ? 'untested' : /^0*\.?0*$/.test(cost) ? 'local · free' : moneyStr(cost) + ' / call'}</b>
      </div>
      <div className="actions" style={{ marginTop: 14, justifyContent: 'space-between' }}>
        {opts ? (
          <div className="seg" role="group" aria-label={'Reasoning effort for ' + profile.name}>
            {opts.map((o) => (
              <button
                type="button"
                key={o}
                data-do="routeReason"
                data-arg={i + '|' + o}
                aria-pressed={String(cfg.reason) === o}
                onClick={() => onReason(profile, o)}
              >
                {o === 'default' ? 'Auto' : o[0]!.toUpperCase() + o.slice(1)}
              </button>
            ))}
          </div>
        ) : (
          <span className="dim" style={{ fontSize: 12 }}>
            {control.kind === 'tokens' ? 'Thinking budget is set in Studio' : 'No reasoning control'}
          </span>
        )}
        <span className="actions">
          {dirty ? <Pill cl="vio">Staged</Pill> : <Pill>{'v' + profile.published.rev}</Pill>}
          <Btn
            label="Tune"
            action="editRole"
            style_="sm ghost"
            arg={String(i)}
            onClick={() => {
              setUi({ agent: i });
              go('studio');
            }}
          />
        </span>
      </div>
    </article>
  );
}

export default function Models() {
  const r = useRouting();
  const focus = useRef<string | null>(null);
  const [epoch, setTick] = useState(0);
  const redraw = () => setTick((n) => n + 1);

  const after = async (id: string | null = null) => {
    focus.current = id;
    await refetchRouting(r.refetch);
    redraw();
  };

  /**
   * Stage a change of one role. Saving the published configuration again is sent too: the server drops an identical
   * draft, so the Staged state clears.
   */
  const stage = async (p: Profile, patch: Partial<ReturnType<typeof fieldsOf>>, id: string | null) => {
    const next = { ...fieldsOf(p.draft ?? p.published), ...patch };
    try {
      if (signature(next) === signature(fieldsOf(p.published)) && !p.draft) return;
      await writes.saveDraft(p.profile_id, next);
      await after(id);
    } catch (error) {
      toastError(error);
      redraw();
    }
  };

  const onModel = (p: Profile, value: string) => {
    const k = value.indexOf('|');
    const pid = value.slice(0, k);
    const cur = fieldsOf(p.draft ?? p.published);
    void stage(p, { provider: pid, model: value.slice(k + 1), reason: 'default', fallback: cur.fallback === pid ? '' : cur.fallback }, 'm-' + p.index);
  };
  const onReason = (p: Profile, reason: string) => void stage(p, { reason }, null);

  const run = async (act: () => Promise<void>) => {
    try {
      await act();
    } catch (error) {
      toastError(error);
    }
  };

  const preset = (key: string, label: string) =>
    run(async () => {
      await writes.stagePreset(key, r.mode);
      await after();
      toast(label + ' routing staged. Publish to use it on new runs.');
    });
  const discard = () =>
    run(async () => {
      await writes.discardStaged(r.mode);
      await after();
      toast('Staged changes discarded');
    });
  const publish = () =>
    run(async () => {
      const result = await writes.publishRouting(r.mode);
      await after();
      if (result.failed.length) return toast(result.failed[0]!.message);
      const n = result.published.length;
      toast('Fixture check passed. Routing published for ' + n + ' agent' + (n > 1 ? 's' : '') + '.');
    });

  const { summary, profiles, providers, catalog, presets } = r;
  return (
    <>
      <Head
        title={
          <>
            The mind behind <em>each agent</em>
          </>
        }
        sub="Choose the model every agent thinks with. Changes are staged here, checked against fixture evidence, then published for future runs. Past runs keep the models they ran on."
        actions={
          <>
            <LinkTo label="Fine-tune in Agent Studio" route="studio" />
            <LinkTo label="Provider connections" route="providers" />
          </>
        }
      />
      {r.ready && profiles && profiles.length === 0 ? (
        <section className="card pad">
          <div className="empty">No agent profiles are set up in this book yet. Model routing appears once profiles are seeded.</div>
        </section>
      ) : r.ready && summary && profiles && providers && catalog && presets ? (
        <>
          <section className="card sumbar" aria-label="Routing summary">
            <div className="stat">
              <span className="eyebrow">Est. model cost per run</span>
              <b>{summary.est_cost_per_run === null ? '—' : moneyStr(summary.est_cost_per_run)}</b>
            </div>
            <div className="stat">
              <span className="eyebrow">Providers in use</span>
              <b>{summary.providers_in_use}</b>
            </div>
            <div className="stat">
              <span className="eyebrow">Deep-reasoning agents</span>
              <b>{summary.deep_agents + ' of ' + profiles.length}</b>
            </div>
            {summary.illustrative ? (
              <span className="dim" style={{ fontSize: 12 }}>
                Traits and costs are illustrative for the demo catalogue.
              </span>
            ) : null}
            <span className="grow" />
            {summary.staged ? (
              <>
                <Pill cl="vio">{summary.staged + ' staged change' + (summary.staged > 1 ? 's' : '')}</Pill>
                <Btn label="Discard" action="routeDiscard" onClick={discard} />
                <Btn label="Test & publish routing" action="routePublish" style_="primary" onClick={publish} />
              </>
            ) : (
              <Pill cl="mint">All agents published</Pill>
            )}
          </section>
          <div className="eyebrow" style={{ margin: '0 0 8px' }}>
            Start from a preset
          </div>
          <div className="presets">
            {presets.map((p) => (
              <button type="button" className="preset" data-do="routePreset" data-arg={p.key} key={p.key} onClick={() => preset(p.key, p.label)}>
                <b>{p.label}</b>
                <span>{p.description}</span>
              </button>
            ))}
          </div>
          <div className="mgrid">
            {profiles.map((p) => (
              <AgentCard key={p.index} profile={p} providers={providers} catalog={catalog} onModel={onModel} onReason={onReason} focus={focus.current} epoch={epoch} />
            ))}
          </div>
        </>
      ) : (
        <section className="card pad">{waiting(r.failed)}</section>
      )}
    </>
  );
}
