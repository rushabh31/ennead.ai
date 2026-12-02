/** Safety controls: four slabs and the automatic guards. Reference `guard()` (lines 1087-1093, 1099-1102). */
import { useState, type ReactNode } from 'react';
import { toast } from '../shell/toast';
import { allEntriesPaused } from '../state/pause';
import { useStore } from '../state/store';
import { useBookData } from '../state/book';
import { Card, EnvPill, Head, Notice } from '../ui/primitives';
import { attempt, guardApi, LIVE_LOCKED_GUARDS, liveApi, useGuards, useJournal, useLiveAccess, type GuardKey } from './admin/data';
import { api, BOOK_REFRESH_MS } from './book/data';
import { useRefreshOnMove } from '../state/hooks';
import { openFlatten } from './book/FlattenDialog';
import { ACTIVE, GUARDS } from './admin/guards';

/** contracts/test-vectors/live-access.json `authority_expired` */
const EXPIRED_REASON = 'Live authority has expired. Unlock again to trade live.';

const Slab = ({ t, stops, leaves, children }: { t: string; stops: string; leaves: string; children: ReactNode }) => (
  <section className="slab">
    <h3>{t}</h3>
    <dl>
      <dt>Stops</dt>
      <dd>{stops}</dd>
      <dt>Leaves</dt>
      <dd>{leaves}</dd>
    </dl>
    <div style={{ marginTop: 'auto' }}>{children}</div>
  </section>
);

export default function Guard() {
  const store = useStore();
  const { env } = useBookData();
  const { accountId } = store;
  const watermark = store.summary?.watermark;
  const journal = useJournal(accountId);
  const guards = useGuards(accountId);
  const { data: access, reload: reloadAccess } = useLiveAccess();
  const [busy, setBusy] = useState(false);
  // the screen remounts on a book switch (`<Screen key={mode}>`) and reads through the shared store cache; a fill or a
  // close moved the account projection: read the journal again
  useRefreshOnMove(watermark, journal.reload, BOOK_REFRESH_MS);

  const orders = journal.data;
  const items = (orders?.items ?? []).filter((i) => ACTIVE.includes(i.status));
  // R-H 5: a partly filled entry still rests at the gateway with leaves; it can be cancelled like an unfilled one
  const working = items.find((i) => i.status === 'Accepted' || i.orders.some((o) => o.kind === 'entry' && o.leaves_qty > 0 && o.cancelable));
  const held = items.find((i) => i.shares_held > 0);
  // an unreadable journal must never block pausing (a risk-reducing action): without it the button pauses
  const allPaused = !!orders && allEntriesPaused(orders.account, store.mandates);
  // R1-13: revoke stays possible once live was unlocked, also after the authority expired (the server keeps the row);
  // after a revoke there is nothing left to revoke
  const serverRevocable = (access as { revocable?: boolean } | undefined)?.revocable;
  const revocable =
    !!access &&
    !access.revoked_at &&
    (serverRevocable ??
      (access.unlocked || access.steps.some((s) => s.key === 'unlock' && !!s.unlocked_at) || access.blocked_reason === EXPIRED_REASON));
  const gs = guards.data;
  // the server answers 422 for these in the live book, so they are shown checked and disabled
  const locked: readonly GuardKey[] = env === 'live' ? LIVE_LOCKED_GUARDS : [];

  const run = async (action: () => Promise<unknown>, message?: string) => {
    setBusy(true);
    if ((await attempt(action)) && message) toast(message);
    setBusy(false);
  };
  const changed = () => Promise.all([store.refetch(['summary', 'runs', 'mandates', 'activity']), journal.reload()]);

  const pause = () =>
    run(async () => {
      if (!accountId) return;
      if (allPaused) {
        await guardApi.resume(accountId, 'Resumed from Safety controls');
        // mandates paused one by one on Mandates are part of "all paused": resume them too
        for (const m of store.mandates ?? []) if (m.paused) await api.setMandatePaused({ mandateId: m.mandate_id }, { paused: false });
      } else await guardApi.pause(accountId, 'Paused from Safety controls');
      await changed();
      toast(allPaused ? 'Entries resumed' : 'New entries paused. Open positions keep their protection.');
    });
  const cancel = () =>
    run(async () => {
      if (!accountId) return;
      const res = await guardApi.cancelWorking(accountId);
      await changed();
      // R-H 4: the server answered "requested" (cancel_pending); say how many it admitted, not that they are gone
      const n = res.canceled.length;
      toast(n ? `Cancel requested for ${n} working order${n === 1 ? '' : 's'}.` : 'No working order was cancelled.');
    });
  const flatten = () => {
    if (!accountId || !held) return;
    openFlatten(accountId, held);
  };
  const revoke = () =>
    run(async () => {
      await liveApi.revoke('Revoked from Safety controls');
      reloadAccess();
      await store.refetch(['me', 'liveAccess', 'activity']);
      toast('Live authority revoked. The live book is locked.');
    });
  const flip = (key: GuardKey) =>
    busy ? undefined : run(async () => {
      const state = guards.data;
      if (!state || !accountId) return;
      await guardApi.put(accountId, { ...state, [key]: !state[key] });
      guards.reload();
      await store.refetch(['activity']);
    });

  return (
    <>
      <Head
        title={
          <>
            Safety <em>controls</em>
          </>
        }
        sub={`Four controls with four different effects, acting on the ${env} book. Know which one you are reaching for before you need it.`}
        actions={<EnvPill x="book" />}
      />
      <div className="tiles" style={{ marginBottom: 16, gridTemplateColumns: 'repeat(auto-fit,minmax(240px,1fr))' }}>
        <Slab t="Pause new entries" stops="Any new order from the crew, on every mandate in this book." leaves="Open positions and their stops keep working.">
          <button type="button" className={'btn ' + (allPaused ? 'primary' : 'danger')} data-do="guardPause" disabled={busy} onClick={pause}>
            {allPaused ? 'Resume entries' : 'Pause all entries'}
          </button>
        </Slab>
        <Slab t="Cancel working orders" stops="Unfilled orders still resting at the gateway." leaves="Filled shares and their protection are untouched.">
          <button type="button" className="btn danger" data-do="guardCancel" disabled={busy || !working} onClick={cancel}>
            Cancel working order
          </button>
        </Slab>
        <Slab t="Flatten everything" stops="Sells every held share at market. It can fill worse than the last price." leaves="Mandates stay active for the next run.">
          <button
            type="button"
            className="btn danger"
            data-do="flatten"
            data-arg={held?.display_id ?? ''}
            disabled={!(held && held.status !== 'Accepted')}
            onClick={flatten}
          >
            Flatten position
          </button>
        </Slab>
        <Slab t="Revoke live authority" stops="All agent authority in the live book. Live locks again." leaves="Positions are not sold. Paper is unaffected.">
          <button type="button" className="btn danger" data-do="liveRevoke" disabled={busy || !revocable} onClick={revoke}>
            Revoke and lock
          </button>
        </Slab>
      </div>
      <Card title="Automatic guards" sub="These act without waiting for a model or for you, in both books">
        {gs ? (
          <div className="pad" style={{ paddingTop: 4, paddingBottom: 4 }}>
            {GUARDS.map(([id, key, title, effect]) => (
              <div className="row" key={id}>
                <div>
                  <strong style={{ fontSize: 14, fontWeight: 600 }}>{title}</strong>
                  <small>{effect}</small>
                </div>
                <div>
                  <button
                    type="button"
                    className="switch"
                    role="switch"
                    aria-checked={gs[key]}
                    aria-label={title}
                    data-do="liveAuto"
                    data-arg={id}
                    disabled={locked.includes(key)}
                    aria-busy={busy || undefined}
                    onClick={() => void flip(key)}
                  />
                </div>
              </div>
            ))}
          </div>
        ) : (
          <div className="pad">{guards.error ? <Notice>{guards.error}</Notice> : <div className="empty">Loading…</div>}</div>
        )}
      </Card>
    </>
  );
}
