/** The five live-access steps (reference `golive()`, lines 1076-1086; `liveSubmit`, 1108-1115). */
import { useRef, useState, type FormEvent, type ReactNode } from 'react';
import { copy } from '../../copy';
import { toast } from '../../shell/toast';
import { marketConnection, useUniverse } from '../../state/connections';
import { useLoad } from '../../state/hooks';
import { useDiscovery } from '../../state/reads';
import { useStore } from '../../state/store';
import { moneyStr, smoney } from '../../ui/format';
import { Btn, Field, Icon, Input, Notice, Pill, Select } from '../../ui/primitives';
import { AUTHORITY_LABEL, AUTO, authorityCode, EXPIRY_LABEL, expiryCode, liveApi, saveLive, stepsOf, type LiveAccess } from './data';

const EXPIRY_OPTIONS = Object.values(EXPIRY_LABEL);

const asText = (form: HTMLFormElement) => Object.fromEntries(new FormData(form)) as Record<string, string>;

function useSubmit(close: () => void, reload: () => void) {
  const store = useStore();
  const busy = useRef(false);
  return (write: (d: Record<string, string>) => Promise<unknown>) => async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (busy.current) return;
    busy.current = true;
    const ok = await saveLive(store, reload, () => write(asText(event.currentTarget)));
    busy.current = false;
    if (ok) {
      close();
      toast('Saved');
    }
  };
}

function BrokerForm({ access, close, reload }: { access: LiveAccess; close: () => void; reload: () => void }) {
  const { broker } = stepsOf(access);
  const submit = useSubmit(close, reload)((d) =>
    liveApi.broker({ broker: d.broker as 'Alpaca' | 'Robinhood MCP', alias: d.alias!.trim(), ref: d.ref!.trim() }),
  );
  return (
    <form id="liveBrokerForm" onSubmit={submit}>
      <div className="cols">
        <Field label="Broker">
          <Select name="broker" options={['Alpaca', 'Robinhood MCP']} value={broker.broker || 'Alpaca'} />
        </Field>
        <Field label="Account alias">
          <Input name="alias" value={broker.alias || ''} required maxLength={40} placeholder="Main live account" />
        </Field>
      </div>
      <Field label="Credential reference" help="A vault reference. The key itself never enters the browser or reaches a model.">
        <Input name="ref" value={broker.ref || 'vault:broker/'} required pattern="vault:.+" />
      </Field>
      <button type="submit" className="btn primary">
        Save connection
      </button>
    </form>
  );
}

function LimitsForm({ access, close, reload }: { access: LiveAccess; close: () => void; reload: () => void }) {
  const { limits } = stepsOf(access);
  // Money stays a decimal string; the server owns the cross-field rule and answers with its message.
  const submit = useSubmit(close, reload)((d) =>
    liveApi.limits({ capital: d.capital!, planned_loss: d.loss!, stress_limit: d.stress!, daily_loss: d.dayLoss! }),
  );
  return (
    <form id="liveLimitsForm" onSubmit={submit}>
      <div className="cols">
        <Field label="Live allocation · USD" help="The most the crew can reserve in the live book.">
          <Input name="capital" value={limits.capital} type="number" min="1" step="0.01" required />
        </Field>
        <Field label="Planned loss per trade · USD" help="Loss if the stop fills at its trigger.">
          <Input name="loss" value={limits.planned_loss} type="number" min="0.01" step="0.01" required />
        </Field>
        <Field label="Gap stress limit · USD" help="Loss if price gaps through the stop.">
          <Input name="stress" value={limits.stress_limit} type="number" min="0.01" step="0.01" required />
        </Field>
        <Field label="Daily loss ceiling · USD" help="Realized and marked losses. Resets 16:00 ET.">
          <Input name="dayLoss" value={limits.daily_loss} type="number" min="0.01" step="0.01" required />
        </Field>
      </div>
      <button type="submit" className="btn primary">
        Save live limits
      </button>
    </form>
  );
}

function AuthorityForm({ access, close, reload }: { access: LiveAccess; close: () => void; reload: () => void }) {
  const { authority } = stepsOf(access);
  const submit = useSubmit(close, reload)((d) =>
    liveApi.authority({ authority: authorityCode(d.authority!), expiry: expiryCode(d.expiry!) }),
  );
  return (
    <form id="liveAuthForm" onSubmit={submit}>
      <div className="cols">
        <Field label="What the crew may do" help="Start with reviewing every proposal. You can widen it later.">
          <Select
            name="authority"
            options={[AUTHORITY_LABEL.review, AUTO]}
            value={authority.authority ? AUTHORITY_LABEL[authority.authority] : AUTHORITY_LABEL.review}
          />
        </Field>
        <Field label="Authority expires" help="Expired authority drops the crew to research only.">
          <Select
            name="expiry"
            options={EXPIRY_OPTIONS}
            value={authority.expiry_choice ? EXPIRY_LABEL[authority.expiry_choice] : EXPIRY_LABEL.session}
          />
        </Field>
      </div>
      <button type="submit" className="btn primary">
        Save authority
      </button>
    </form>
  );
}

const PHRASE = 'GO LIVE';

function UnlockForm({ close, reload, locked }: { close: () => void; reload: () => void; locked: boolean }) {
  const store = useStore();
  const [text, setText] = useState('');
  const [busy, setBusy] = useState(false);
  // the server's refusal (e.g. the Alpaca live account still allows shorting) stays on the step, not only in a toast
  const [problem, setProblem] = useState<string>();
  const go = async () => {
    setBusy(true);
    setProblem(undefined);
    const ok = await saveLive(store, reload, () =>
      liveApi.unlock(text).catch((e: unknown) => {
        setProblem(e instanceof Error ? e.message : String(e));
        throw e;
      }),
    );
    setBusy(false);
    if (ok) {
      close();
      toast('Live trading unlocked. Use the Paper / Live switch at the top.');
    }
  };
  return (
    <>
      <label className="field" style={{ maxWidth: 340 }}>
        <span>Type GO LIVE to unlock the live book</span>
        <input id="armText" autoComplete="off" disabled={locked} placeholder="GO LIVE" onChange={(e) => setText(e.target.value)} />
      </label>
      <button
        type="button"
        className="btn primary lg"
        id="armBtn"
        data-do="liveArm"
        disabled={locked || busy || text !== PHRASE}
        onClick={go}
      >
        <Icon k="live" />
        Unlock live trading
      </button>
      {problem ? <Notice cls="bad">{problem}</Notice> : null}
    </>
  );
}

/**
 * Real desk: the crew's shortlist rules of the live connection, read-only, next to the live limits (they are live
 * terms too: changing them re-locks live access). "Pinned" counts the owner's "Always include" symbols.
 */
function LiveShortlist() {
  const store = useStore();
  useLoad(['liveConnections']);
  const id = marketConnection(store.liveConnections, 'live')?.connection_id;
  const policy = useDiscovery(id).data?.policy;
  const pinned = useUniverse(id).data?.pinned;
  if (!policy || !pinned) return null;
  return (
    <p className="muted" style={{ fontSize: 13 }}>
      {copy.deskStatus.liveShortlist(policy.enabled, pinned.length, policy.excludes.length)}
    </p>
  );
}

export function Stepper({ access, reload, locked = false }: { access: LiveAccess; reload: () => void; locked?: boolean }) {
  const [editing, setEditing] = useState<number | null>(null);
  const s = stepsOf(access);
  const st = [s.broker.done, s.proof.done, s.limits.done, s.authority.done, s.unlock.done || access.unlocked];
  const first = st.indexOf(false);
  const cur = editing != null ? editing : first;
  const close = () => setEditing(null);
  const key = access.revision;
  const real = useStore().summary?.workspace_kind === 'real';

  const body: (() => ReactNode)[] = [
    () => <BrokerForm key={key} access={access} close={close} reload={reload} />,
    () =>
      st[1] ? null : (
        <p className="muted" style={{ fontSize: 13 }}>
          {real
            ? 'Switch to Paper, approve a proposal in the Agent Room and let it close.'
            : 'Switch to Paper, approve the KITE proposal in the Agent Room and let it close.'}
        </p>
      ),
    () => <LimitsForm key={key} access={access} close={close} reload={reload} />,
    () => <AuthorityForm key={key} access={access} close={close} reload={reload} />,
    () => <UnlockForm close={close} reload={reload} locked={locked} />,
  ];
  const n = s.proof.closed_trades;
  const meta: [string, ReactNode][] = [
    ['Connect a broker', st[0] ? s.broker.summary ?? [s.broker.broker, s.broker.alias, s.broker.ref].join(' · ') : 'Pick the account the crew may trade in and point to its vault credential.'],
    [
      'Prove it on paper',
      st[1]
        ? `${n} closed paper trade${n > 1 ? 's' : ''} reconciled · net ${smoney(s.proof.net)}`
        : 'Close at least one paper trade and reconcile its receipt first. None yet.',
    ],
    [
      'Set live limits',
      st[2]
        ? `${moneyStr(s.limits.capital)} allocation · ${moneyStr(s.limits.planned_loss)} per trade · ${moneyStr(s.limits.stress_limit)} gap · ${moneyStr(s.limits.daily_loss)} per day`
        : 'These become the limits of your live mandate. You can edit them later under Mandates.',
    ],
    [
      'Choose authority',
      st[3] && s.authority.authority
        ? `${AUTHORITY_LABEL[s.authority.authority]} · expires ${EXPIRY_LABEL[s.authority.expiry_choice ?? 'session'].toLowerCase()}`
        : 'Decide what the crew may do without asking, and for how long.',
    ],
    [
      'Unlock',
      st[4]
        ? 'Live trading is unlocked. Revoke any time from Safety controls.' +
          (access.baseline
            ? ` ${copy.shell.goLiveBaseline}: ${moneyStr(access.baseline.cash)} cash · ${access.baseline.position_count} position${access.baseline.position_count === 1 ? '' : 's'}.`
            : '')
        : 'The last step is yours alone. Agents cannot unlock live trading.',
    ],
  ];

  return (
    <div className="stepper">
      {meta.map((m, i) => {
        const done = st[i]!;
        const isCur = i === cur && (editing != null || !done);
        const locked = !done && i > first && first !== -1 && editing == null;
        return (
          <section
            key={i}
            className={'step ' + (done ? 'done ' : '') + (isCur ? 'cur' : '')}
            style={locked ? { opacity: 0.55 } : undefined}
          >
            <div className="n" aria-hidden="true">
              {done ? '✓' : i + 1}
            </div>
            <div>
              <div className="actions" style={{ justifyContent: 'space-between' }}>
                <h3>{m[0]}</h3>
                {done && [0, 2, 3].includes(i) && !isCur ? (
                  <Btn label="Edit" action="liveEdit" style_="sm ghost" arg={String(i)} onClick={() => setEditing(i)} />
                ) : done ? (
                  <Pill cl="mint">Done</Pill>
                ) : locked ? (
                  <Pill>Locked</Pill>
                ) : null}
              </div>
              <p>{m[1]}</p>
              {i === 2 && real ? <LiveShortlist /> : null}
              {isCur ? <div style={{ marginTop: 14 }}>{body[i]!()}</div> : null}
            </div>
          </section>
        );
      })}
    </div>
  );
}
