/** Create / edit a mandate (port of src/screens/f1/MandateForm.tsx): create or patch, then activate (C-06). */
import { useEffect, useState, type FormEvent } from 'react';
import { api, type ApiError, type Schemas } from '../../../src/api/client';
import { copy } from '../../../src/copy';
import { toast } from '../../../src/shell/toast';
import { useStore } from '../../../src/state/store';
import { Actions, Button, Dialog, Field, formatUsd, Input, Notice, Select } from '../../design/primitives';

type Mandate = Schemas['Mandate'];
type Policy = Schemas['MandatePolicy'];
type Authority = Mandate['authority'];
const t = copy.mandateForm;

/** Contract defaults (desk-api.v1.yaml MandatePolicy). */
const DEFAULTS = {
  settlement_currency: 'USD',
  fee_buffer: '1.00',
  max_active_positions: 1,
  allowed_symbols: ['KITE', 'ORLN', 'VLTA', 'MRDN'],
  stop_type: 'native_stop',
  trigger_reference: 'last_trade',
  protective_limit_offset: '0.00',
  trailing_distance: '0.00',
  max_gross_exposure: '2050.00',
  max_issuer_concentration_pct: '100',
  overnight_exposure: false,
  leverage_cap: '1',
  drawdown_limit: '200.00',
  consecutive_loss_cooldown: 3,
  max_spread_bp: '15',
  max_participation_pct: '5',
  max_slippage_bp: '20',
  max_quote_age_ms: 5000,
  trading_window: { start_et: '09:35', end_et: '15:45' },
  allowed_order_types: ['limit', 'stop', 'market'],
  max_orders_per_day: 10,
  per_call_model_cap: '0.40',
  per_run_model_cap: '1.00',
  authority_expires_at: null,
  loss_reset: 'session',
} as unknown as Policy;

const CHOICES: Partial<Record<keyof Policy, string[]>> = {
  settlement_currency: ['USD'],
  stop_type: ['native_stop', 'native_bracket'],
  trigger_reference: ['last_trade', 'bid'],
  loss_reset: ['session'],
};

function PolicyField({ name, value }: { name: keyof Policy; value: unknown }) {
  if (name === 'trading_window') {
    const w = value as { start_et?: string; end_et?: string };
    return (
      <>
        {(['start_et', 'end_et'] as const).map((k) => (
          <Field key={k} label={t.policy[k]}>
            <Input name={'policy.' + k} defaultValue={w[k]} />
          </Field>
        ))}
      </>
    );
  }
  const label = t.policy[name];
  if (typeof value === 'boolean')
    return (
      <label className="w-check">
        <input name={'policy.' + name} type="checkbox" defaultChecked={value} />
        {label}
      </label>
    );
  const choices = CHOICES[name];
  return (
    <Field label={label}>
      {choices ? (
        <Select name={'policy.' + name} defaultValue={String(value)}>
          {choices.map((o) => (
            <option key={o}>{o}</option>
          ))}
        </Select>
      ) : (
        <Input
          name={'policy.' + name}
          type={typeof value === 'number' ? 'number' : 'text'}
          defaultValue={Array.isArray(value) ? value.join(', ') : ((value as string | number | null) ?? '')}
        />
      )}
    </Field>
  );
}

function readPolicy(form: FormData, base: Policy): Policy {
  const out: Record<string, unknown> = { ...base };
  const text = (k: string) => String(form.get('policy.' + k) ?? '').trim();
  for (const [key, fallback] of Object.entries(DEFAULTS) as [keyof Policy, unknown][]) {
    const was = base[key] ?? fallback;
    if (key === 'trading_window') out[key] = { start_et: text('start_et'), end_et: text('end_et') };
    else if (typeof was === 'boolean') out[key] = form.has('policy.' + key);
    else if (Array.isArray(was))
      out[key] = text(key)
        .split(',')
        .map((s) => s.trim())
        .filter(Boolean);
    else if (typeof was === 'number') out[key] = text(key) === '' ? was : Number(text(key));
    else if (key === 'authority_expires_at') out[key] = text(key) || null;
    else out[key] = text(key) || was;
  }
  return out as Policy;
}

/** "25" or "25.5" -> "25.00" / "25.50" without a float round trip; anything else is invalid. */
const twoDp = (raw: string): string | null => {
  const m = /^(\d+)(?:\.(\d{1,2}))?$/.exec(raw.trim());
  return m ? `${m[1]}.${(m[2] ?? '').padEnd(2, '0')}` : null;
};

const authorityOf = (label: string) => (Object.keys(t.authorities) as Authority[]).find((k) => t.authorities[k] === label)!;

export function MandateForm({ mandate, open, onClose }: { mandate?: Mandate; open: boolean; onClose: () => void }) {
  const { accountId, refetch } = useStore();
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => setProblem(null), [open]);
  const policy = { ...DEFAULTS, ...mandate?.policy } as Policy;
  const preview = mandate
    ? [mandate.preview.freeze_event, mandate.preview.reset, mandate.preview.can_exceed_planned_loss]
    : [t.preview.freeze(formatUsd('100')), t.preview.reset, t.preview.excess];

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (busy || !accountId) return;
    const form = new FormData(event.currentTarget);
    const name = String(form.get('name')).trim();
    const dp = Object.fromEntries(t.amounts.map(([, field]) => [field, twoDp(String(form.get(field) ?? ''))])) as Record<string, string | null>;
    const n = (k: string) => Number(dp[k]);
    if (!name || Object.values(dp).some((v) => v === null || Number(v) <= 0) || n('loss') > n('stress') || n('loss') > n('dayLoss') || n('stress') > n('capital')) {
      setProblem(t.invalid);
      return;
    }
    setProblem(null);
    const input: Schemas['MandateInput'] = {
      name,
      ...(Object.fromEntries(t.amounts.map(([, field, key]) => [key, dp[field]])) as Pick<
        Schemas['MandateInput'],
        'capital' | 'planned_loss' | 'stress_limit' | 'daily_loss' | 'daily_model_budget'
      >),
      strategy: form.get('strategy') as Schemas['MandateInput']['strategy'],
      authority: authorityOf(String(form.get('authority'))),
      policy: readPolicy(form, policy),
    };
    setBusy(true);
    let saved: Mandate | undefined;
    try {
      saved = mandate
        ? await api.patchMandate({ mandateId: mandate.mandate_id }, { ...input, reason: t.updateReason }, { ifMatch: mandate.revision })
        : await api.createMandate({ accountId }, input);
      await api.activateMandate({ mandateId: saved.mandate_id }, { policy_digest: saved.policy_digest }, { ifMatch: saved.revision });
      onClose();
      toast(copy.common.saved);
    } catch (error) {
      const message = (error as ApiError).message;
      setProblem(message);
      toast(message);
      // saved but not activated: show the draft; before that the form stays open for correction
      if (saved) onClose();
    }
    setBusy(false);
    await refetch(['mandates', 'summary', 'activity']);
  };

  return (
    <Dialog open={open} title={mandate ? copy.mandates.editTitle : copy.mandates.create} onClose={onClose}>
      <form className="w-form" onSubmit={submit} noValidate>
        <Field label={t.name}>
          <Input name="name" defaultValue={mandate?.name ?? ''} required maxLength={72} aria-invalid={problem ? true : undefined} />
        </Field>
        <div className="w-cols">
          {t.amounts.map(([label, field, key, fallback]) => (
            <Field key={field} label={label}>
              <Input
                name={field}
                defaultValue={mandate ? String(Number(mandate[key])) : fallback}
                type="number"
                inputMode="decimal"
                min="0.01"
                step="0.01"
                required
                aria-invalid={problem ? true : undefined}
              />
            </Field>
          ))}
        </div>
        <Field label={t.strategy}>
          <Select name="strategy" defaultValue={mandate?.strategy ?? t.strategies[0]}>
            {t.strategies.map((o) => (
              <option key={o}>{o}</option>
            ))}
          </Select>
        </Field>
        <Field label={t.authority}>
          <Select name="authority" defaultValue={t.authorities[mandate?.authority ?? 'review']}>
            {Object.values(t.authorities).map((o) => (
              <option key={o}>{o}</option>
            ))}
          </Select>
        </Field>
        <details className="w-details">
          <summary>{t.advanced}</summary>
          <div className="w-cols">
            {(Object.keys(DEFAULTS) as (keyof Policy)[]).map((k) => (
              <PolicyField key={k} name={k} value={policy[k]} />
            ))}
          </div>
          <Notice>{preview.join(' ')}</Notice>
        </details>
        {problem ? <Notice tone="loss">{problem}</Notice> : null}
        <Actions>
          <Button onClick={onClose}>Cancel</Button>
          <Button type="submit" kind="primary" busy={busy}>
            {t.save}
          </Button>
        </Actions>
      </form>
    </Dialog>
  );
}
