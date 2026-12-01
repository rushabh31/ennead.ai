/** Exposure and protection (port of src/screens/f1/ExposureCard.tsx): protection, reservation, unknown submissions, cancel, pause, flatten. */
import { useState } from 'react';
import { api, type Schemas } from '../../../src/api/client';
import { copy } from '../../../src/copy';
import { attempt } from '../../../src/screens/f1/shared';
import { toast } from '../../../src/shell/toast';
import { useStore } from '../../../src/state/store';
import { Actions, Button, Dialog, Empty, Money, Notice, Panel, Pill, Row } from '../../design/primitives';

export type Journal = Schemas['OrderJournal'];
type Item = Journal['items'][number];
const t = copy.exposure;

export const ACTIVE = ['Accepted', 'Partial fill', 'Open', 'Exiting'];
export const needsAttention = (i: Item) => ACTIVE.includes(i.status) || i.reservation.state === 'held' || (i.unknown_submissions ?? 0) > 0;
export const showExposure = (j: Journal) => j.account.paused || j.open_breaks > 0 || j.items.some(needsAttention);

const isUnknown = (state: string) => state.toLowerCase().includes('unknown');

export function FlattenDialog({ plan, onClose, onDone }: { plan: Schemas['FlattenPlan'] | null; onClose: () => void; onDone: () => void }) {
  const [busy, setBusy] = useState(false);
  const confirm = async () => {
    if (!plan) return;
    setBusy(true);
    const ok = await attempt(() => api.executeFlatten({ accountId: plan.account_id }, { plan_digest: plan.plan_digest, reason: t.flattenReason }));
    setBusy(false);
    if (!ok) return;
    onClose();
    toast(t.flattenSent);
    onDone();
  };
  return (
    <Dialog open={!!plan} title={t.flattenTitle} onClose={onClose}>
      {plan ? (
        <>
          {plan.lines.length ? (
            plan.lines.map((l) => <Row key={l.instrument_id} l={l.instrument_id} r={t.flattenSell(l.sell_qty, l.held_qty)} />)
          ) : (
            <Empty>{t.flattenEmpty}</Empty>
          )}
          <Row l={t.flattenCancels} r={plan.cancels.length} />
          {plan.blocked_reasons.map((reason) => (
            <div key={reason} style={{ marginTop: 'var(--s-3)' }}>
              <Notice tone="loss">{reason}</Notice>
            </div>
          ))}
          {plan.blocked_reasons.length ? null : (
            <Actions>
              <Button onClick={onClose}>Keep positions</Button>
              <Button kind="danger" busy={busy} onClick={confirm}>
                {t.confirm}
              </Button>
            </Actions>
          )}
        </>
      ) : null}
    </Dialog>
  );
}

/** One run that needs attention. Lines are separated by rules, not nested panels. */
function Position({ i, busy, onCancel }: { i: Item; busy: boolean; onCancel: (intentId: string) => void }) {
  const gap = i.protection.uncovered_qty > 0;
  const pct = i.protection.desired_qty > 0 ? Math.min(100, (i.protection.confirmed_qty / i.protection.desired_qty) * 100) : 0;
  return (
    <div>
      <Row l={<strong style={{ color: 'var(--ink)' }}>{i.display_id + ' · ' + i.instrument}</strong>} r={<Pill>{i.status}</Pill>} />
      <Row
        l={t.protected}
        r={
          <span className="w-inline" style={{ justifyContent: 'flex-end' }}>
            <span className="w-cover" data-gap={gap || undefined} role="img" aria-label={t.ofDesired(i.protection.confirmed_qty, i.protection.desired_qty)}>
              <span style={{ width: pct + '%' }} />
            </span>
            {t.ofDesired(i.protection.confirmed_qty, i.protection.desired_qty)}
          </span>
        }
      />
      {gap ? <Row l={t.uncovered} r={<Pill tone="plan">{t.uncoveredShares(i.protection.uncovered_qty)}</Pill>} /> : null}
      <Row l={t.reservation} r={<Money value={i.reservation.remaining} />} />
      {i.unknown_submissions ? <Row l={t.unknown} r={<Pill tone="plan">{t.unknownCount(i.unknown_submissions)}</Pill>} /> : null}
      {i.orders
        .filter((o) => o.cancelable || isUnknown(o.state))
        .map((o) => (
          <Row
            key={o.intent_id}
            l={t.order(o.side, o.quantity, o.filled_qty, o.leaves_qty)}
            r={
              <span className="w-inline" style={{ justifyContent: 'flex-end' }}>
                <Pill tone={isUnknown(o.state) ? 'plan' : 'neutral'}>{o.state}</Pill>
                {o.cancelable ? (
                  <Button size="sm" disabled={busy} onClick={() => onCancel(o.intent_id)} aria-label={t.cancel + ' ' + t.order(o.side, o.quantity, o.filled_qty, o.leaves_qty)}>
                    {t.cancel}
                  </Button>
                ) : null}
              </span>
            }
          />
        ))}
    </div>
  );
}

export function ExposureCard({ journal, accountId, reload }: { journal: Journal; accountId: string; reload: () => void }) {
  const { refetch } = useStore();
  const [busy, setBusy] = useState(false);
  const [plan, setPlan] = useState<Schemas['FlattenPlan'] | null>(null);
  const act = async (action: () => Promise<unknown>, message?: string) => {
    setBusy(true);
    if ((await attempt(action)) && message) toast(message);
    reload();
    await refetch(['summary', 'runs']);
    setBusy(false);
  };
  const { paused } = journal.account;
  const items = journal.items.filter(needsAttention);
  return (
    <Panel title={t.title}>
      {items.map((i) => (
        <div key={i.run_id} style={{ borderTop: '1px solid var(--hairline)', paddingTop: 'var(--s-2)', marginTop: 'var(--s-2)' }}>
          <Position i={i} busy={busy} onCancel={(id) => act(() => api.cancelOrder({ intentId: id }), t.cancelSent)} />
        </div>
      ))}
      {journal.open_breaks > 0 ? <Row l={t.breaks} r={<Pill tone="plan">{journal.open_breaks}</Pill>} /> : null}
      <Row l={t.account} r={<Pill tone={paused ? 'plan' : 'gain'}>{paused ? t.paused : t.allowed}</Pill>} />
      <div className="w-actions">
        <Button
          busy={busy}
          onClick={() =>
            act(() => (paused ? api.resumeAccount({ accountId }, { reason: t.resumeReason }) : api.pauseAccount({ accountId }, { reason: t.pauseReason })))
          }
        >
          {paused ? t.resume : t.pause}
        </Button>
        <Button
          kind="danger"
          busy={busy}
          onClick={() =>
            attempt(async () => {
              setPlan(await api.previewFlatten({ accountId }, {}));
            })
          }
        >
          {t.flatten}
        </Button>
      </div>
      <FlattenDialog plan={plan} onClose={() => setPlan(null)} onDone={reload} />
    </Panel>
  );
}
