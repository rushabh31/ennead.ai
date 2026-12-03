/**
 * Reference `mandateForm` (mock line 747) and its submit (line 1035): four fieldsets, create or edit.
 * The server validates the limits (its 422 message is shown as the toast); this form sends the amounts
 * as typed, padded to two decimals by text, and compares nothing.
 */
import { useState, type FormEvent } from 'react';
import type { Schemas } from '../../api/client';
import { closeDialog, openDialog } from '../../shell/dialog';
import { toast } from '../../shell/toast';
import { SAVED } from '../common';
import { useStore } from '../../state/store';
import { useBookData } from '../../state/book';
import { copy } from '../../copy';
import { Field, Input, Select } from '../../ui/primitives';
import { api, attempt, dec2 } from './data';
import { EXPLORATION_LABEL } from '../../room/RunHead';

type Mandate = Schemas['Mandate'];
type Authority = Mandate['authority'];

/** The mock's labels; the contract's `Authority` values are on the left. */
export const AUTHORITY: Record<Authority, string> = {
  auto_paper: 'Automatic execution',
  review: 'Review every proposal',
  research_only: 'Research only',
};
/** Finding edge 7 (X-1): never presented as edge or profit. */
const EXPLORATION_HELP =
  'Paper only. The crew may trade the best eligible pair without model support: one open position, one entry a day, at most 200.00, 20 entries, then it turns off. Expect small paper losses; it never counts toward live approval.';
const EXPLORATION_CONFIRM = 'Type EXPLORE PAPER to turn exploration on';
/** SW2 (owner decision 2026-12-03): the person's consent to overnight holds, paper only. */
export const OVERNIGHT_LABEL = 'Hold overnight (paper only)';
const STRATEGIES = ['Event continuation', 'Range breakout', 'Trend following'];

const DEFAULTS = { name: '', capital: '2050.00', planned_loss: '25.00', stress_limit: '55.00', daily_loss: '100.00', daily_model_budget: '3.00' };

function MandateForm({ mandate }: { mandate?: Mandate }) {
  const { accountId, refetch, summary } = useStore();
  const { env } = useBookData();
  const [busy, setBusy] = useState(false);
  // Ennead_10: a new mandate starts on Automatic execution. The live book keeps the safer default (the crew never
  // starts on its own there; widening authority is a Live access step, not a form default).
  const m = mandate ?? { ...DEFAULTS, strategy: STRATEGIES[0]!, authority: (env === 'live' ? 'review' : 'auto_paper') as Authority };
  const reset = summary?.daily_loss?.reset_label;
  // real desk row 16: whether the mandate trades the crew's shortlist (saved on its own call, only when changed)
  const real = summary?.workspace_kind === 'real';
  const followed = mandate?.follow_discovery ?? false;
  const [follow, setFollow] = useState(followed);
  // finding edge 7 (X-1): the paper-only exploration lane, saved on its own call with a typed confirmation
  const paper = real && (mandate?.environment ?? env) === 'paper';
  const explored = mandate?.exploration?.enabled ?? false;
  const [explore, setExplore] = useState(explored);
  // SW2: saved in the mandate's policy (`overnight_exposure`) with the rest of the form; the server keeps it on paper only
  const [overnight, setOvernight] = useState(mandate?.policy?.overnight_exposure ?? false);

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (busy || !accountId) return;
    const d = new FormData(event.currentTarget);
    const text = (k: string) => String(d.get(k) ?? '');
    const authority = (Object.keys(AUTHORITY) as Authority[]).find((k) => AUTHORITY[k] === text('authority'))!;
    const input: Schemas['MandateInput'] = {
      name: text('name').trim(),
      capital: dec2(text('capital')),
      planned_loss: dec2(text('loss')),
      stress_limit: dec2(text('stress')),
      daily_loss: dec2(text('dayLoss')),
      daily_model_budget: dec2(text('budget')),
      strategy: text('strategy') as Mandate['strategy'],
      authority,
    };
    // a create sends only the switch; the server fills every other policy default
    const policy = paper && mandate?.policy ? { ...mandate.policy, overnight_exposure: overnight } : mandate?.policy;
    if (!mandate && paper && overnight) input.policy = { overnight_exposure: true } as Schemas['MandatePolicy'];
    setBusy(true);
    let saved: Mandate | undefined;
    const ok = await attempt(async () => {
      saved = mandate
        ? await api.patchMandate(
            { mandateId: mandate.mandate_id },
            { ...input, policy, reason: 'Limits edited in the workspace' },
            { ifMatch: mandate.revision },
          )
        : await api.createMandate({ accountId }, input);
    });
    // saved but not activated (for example a locked live book): show the draft with the server's reason
    let activated = true;
    if (ok && saved) {
      const done = saved;
      activated = await attempt(() => api.activateMandate({ mandateId: done.mandate_id }, { policy_digest: done.policy_digest }, { ifMatch: done.revision }));
      // a refused follow change (for example on a locked live book) keeps its error toast instead of "Saved"
      if (real && follow !== followed && !(await attempt(() => api.putMandateDiscovery({ mandateId: done.mandate_id }, { follow_discovery: follow }))))
        activated = false;
      // a refused exploration change (live book, missing confirmation, used up) keeps its error toast
      const confirmation = text('exploreConfirm').trim();
      if (
        paper &&
        explore !== explored &&
        !(await attempt(() =>
          api.setMandateExploration({ mandateId: done.mandate_id }, explore ? { enabled: true, confirmation } : { enabled: false }),
        ))
      )
        activated = false;
    }
    setBusy(false);
    if (ok) {
      closeDialog();
      if (activated) toast(SAVED);
    }
    await refetch(['mandates', 'summary', 'activity']);
  };

  return (
    <form id="mandateForm" data-id={mandate?.mandate_id ?? ''} onSubmit={submit}>
      <Field label="Mandate name">
        <Input name="name" value={m.name} required maxLength={72} />
      </Field>
      <fieldset>
        <legend>1 · Allocation</legend>
        <Field label="Capital allocation · USD" help={'Funds this mandate may reserve from the ' + env + ' account.'}>
          <Input name="capital" value={m.capital} type="number" min="0.01" step="0.01" required />
        </Field>
      </fieldset>
      <fieldset>
        <legend>2 · Loss limits</legend>
        <div className="cols">
          <Field label="Planned loss per trade · USD" help="Loss if the stop fills at its trigger.">
            <Input name="loss" value={m.planned_loss} type="number" min="0.01" step="0.01" required />
          </Field>
          <Field label="Gap stress limit · USD" help="Largest loss you accept if a gap fills through the stop.">
            <Input name="stress" value={m.stress_limit} type="number" min="0.01" step="0.01" required />
          </Field>
        </div>
        <Field label="Daily loss ceiling · USD" help={'Realized and marked losses count.' + (reset ? ' Resets ' + reset + '.' : '')}>
          <Input name="dayLoss" value={m.daily_loss} type="number" min="0.01" step="0.01" required />
        </Field>
      </fieldset>
      <fieldset>
        <legend>3 · Strategy and model spend</legend>
        <Field label="Approved strategy">
          <Select name="strategy" options={STRATEGIES} value={m.strategy} />
        </Field>
        <Field label="Daily model budget · USD">
          <Input name="budget" value={m.daily_model_budget} type="number" min="0.01" step="0.01" required />
        </Field>
      </fieldset>
      <fieldset>
        <legend>4 · Authority</legend>
        <Field label="Execution authority" help="Automatic execution lets the crew trade on its own inside these limits. Review every proposal asks you before any order is sent.">
          <Select name="authority" options={Object.values(AUTHORITY)} value={AUTHORITY[m.authority]} />
        </Field>
        {real ? (
          // a live mandate's follow switch is a live term: saving it re-locks live access
          <Field label={copy.deskStatus.followSwitch} help={(mandate?.environment ?? env) === 'live' ? copy.deskStatus.relockWarning : undefined}>
            <button type="button" className="switch" role="switch" aria-checked={follow} onClick={() => setFollow(!follow)} />
          </Field>
        ) : null}
        {paper ? (
          <Field label={EXPLORATION_LABEL} help={EXPLORATION_HELP}>
            <button type="button" className="switch" role="switch" aria-checked={explore} onClick={() => setExplore(!explore)} />
          </Field>
        ) : null}
        {paper && explore && !explored ? (
          <Field label={EXPLORATION_CONFIRM}>
            <Input name="exploreConfirm" autoComplete="off" required />
          </Field>
        ) : null}
        {paper ? (
          <Field label={OVERNIGHT_LABEL}>
            <button type="button" className="switch" role="switch" aria-checked={overnight} onClick={() => setOvernight(!overnight)} />
          </Field>
        ) : null}
      </fieldset>
      <button type="submit" className="btn primary">
        Save mandate
      </button>
    </form>
  );
}

/**
 * Desk "Ask me before each order" / "Let the crew trade on its own" (mock `authToggle`): the same mandate with only its
 * authority changed, saved through the existing update and activate calls. True when both calls were accepted.
 */
export async function setMandateAuthority(mandate: Mandate, authority: Authority): Promise<boolean> {
  const input: Schemas['MandateInput'] = {
    name: mandate.name,
    capital: mandate.capital,
    planned_loss: mandate.planned_loss,
    stress_limit: mandate.stress_limit,
    daily_loss: mandate.daily_loss,
    daily_model_budget: mandate.daily_model_budget,
    strategy: mandate.strategy,
    authority,
  };
  let saved: Mandate | undefined;
  const ok = await attempt(async () => {
    saved = await api.patchMandate(
      { mandateId: mandate.mandate_id },
      { ...input, policy: mandate.policy, reason: 'Authority changed from the Desk' },
      { ifMatch: mandate.revision },
    );
  });
  if (!ok || !saved) return false;
  const done = saved;
  return attempt(() => api.activateMandate({ mandateId: done.mandate_id }, { policy_digest: done.policy_digest }, { ifMatch: done.revision }));
}

export function openMandateForm(mandate?: Mandate): void {
  openDialog(mandate ? 'Edit mandate' : 'Create mandate', <MandateForm mandate={mandate} />);
}
