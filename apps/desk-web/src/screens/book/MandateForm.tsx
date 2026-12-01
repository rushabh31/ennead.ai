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
import { Field, Input, Select } from '../../ui/primitives';
import { api, attempt, dec2 } from './data';

type Mandate = Schemas['Mandate'];
type Authority = Mandate['authority'];

/** The mock's labels; the contract's `Authority` values are on the left. */
export const AUTHORITY: Record<Authority, string> = {
  review: 'Review every proposal',
  auto_paper: 'Automatic execution',
  research_only: 'Research only',
};
const STRATEGIES = ['Event continuation', 'Range breakout', 'Trend following'];

const DEFAULTS = { name: '', capital: '2050.00', planned_loss: '25.00', stress_limit: '55.00', daily_loss: '100.00', daily_model_budget: '3.00' };

function MandateForm({ mandate }: { mandate?: Mandate }) {
  const { accountId, refetch, summary } = useStore();
  const { env } = useBookData();
  const [busy, setBusy] = useState(false);
  const m = mandate ?? { ...DEFAULTS, strategy: STRATEGIES[0]!, authority: 'review' as Authority };
  const reset = summary?.daily_loss?.reset_label;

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
    setBusy(true);
    let saved: Mandate | undefined;
    const ok = await attempt(async () => {
      saved = mandate
        ? await api.patchMandate(
            { mandateId: mandate.mandate_id },
            { ...input, policy: mandate.policy, reason: 'Limits edited in the workspace' },
            { ifMatch: mandate.revision },
          )
        : await api.createMandate({ accountId }, input);
    });
    // saved but not activated (for example a locked live book): show the draft with the server's reason
    let activated = true;
    if (ok && saved) {
      const done = saved;
      activated = await attempt(() => api.activateMandate({ mandateId: done.mandate_id }, { policy_digest: done.policy_digest }, { ifMatch: done.revision }));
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
        <Field label="Execution authority" help="Review every proposal asks you in the Agent Room before any order is sent.">
          <Select name="authority" options={Object.values(AUTHORITY)} value={AUTHORITY[m.authority]} />
        </Field>
      </fieldset>
      <button type="submit" className="btn primary">
        Save mandate
      </button>
    </form>
  );
}

export function openMandateForm(mandate?: Mandate): void {
  openDialog(mandate ? 'Edit mandate' : 'Create mandate', <MandateForm mandate={mandate} />);
}
