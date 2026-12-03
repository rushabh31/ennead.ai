/**
 * Mock `desk()` left column: "Needs you · i of n" with the current item, or the all-clear card. Items come only
 * from `getAttention` (queue.ts); all-clear needs the guard to pass. Selection is kept by key and announced.
 */
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { api } from '../../api/client';
import { announce } from '../../shell/announce';
import { toast } from '../../shell/toast';
import { useUi } from '../../room/uiState';
import { useActions } from '../../state/actions';
import { useDeskStatus, useStore } from '../../state/store';
import { isTerminal } from '../../room/model';
import { useLoad } from '../../state/hooks';
import { useLiveHealth } from '../admin/data';
import { moneyStr, smoney } from '../../ui/format';
import { AGlyph, Btn, Empty, Icon, LinkTo, Notice } from '../../ui/primitives';
import { openFlatten } from '../book/FlattenDialog';
import { ApprovalItem } from './ApprovalItem';
import { AutoPanel } from './AutoPanel';
import { StatusCard } from './StatusCard';
import { openRun, startRun, useRunSymbol, type Run } from './data';
import { deskItemTitle, stagedLine, useDeskIndex, useDeskQueue, type DeskItem } from './queue';

const ACTIVE = ['Accepted', 'Partial fill', 'Open', 'Exiting'];

function ListItem({ role, line, sub, children }: { role: number; line: string; sub: string; children: React.ReactNode }) {
  return (
    <section className="card pad">
      <div className="listrow">
        <AGlyph role={role} cls="lg" />
        <div>
          <strong style={{ fontSize: 16 }}>{line}</strong>
          <small>{sub}</small>
        </div>
      </div>
      <div className="formactions">{children}</div>
    </section>
  );
}

/** "Resume entries": busy while in flight, then a toast; `arg` is the mock's `data-arg` (the mandate id). */
function ResumeButton({ arg = '', onResume }: { arg?: string; onResume: () => Promise<unknown> }) {
  const [busy, setBusy] = useState(false);
  return (
    <Btn
      label="Resume entries"
      action="pause"
      style_="primary"
      arg={arg}
      disabled={busy}
      onClick={async () => {
        setBusy(true);
        try {
          await onResume();
          toast('Entries resumed');
        } catch (e) {
          toast(e instanceof Error ? e.message : String(e));
        } finally {
          setBusy(false);
        }
      }}
    />
  );
}

export function QueueItemBody({ item, onChanged }: { item: DeskItem; onChanged?: () => unknown }) {
  const { accountId, orders, refetch } = useStore();
  const actions = useActions();
  switch (item.kind) {
    case 'decision':
      return <ApprovalItem runId={item.runId} displayId={item.displayId} symbol={item.symbol} />;
    case 'unprotected': {
      const working = item.working ? ` ${item.working} shares are still working${item.workingLimit ? ' at ' + moneyStr(item.workingLimit) : ''}.` : '';
      const journal = orders?.items.find((o) => o.run_id === item.runId);
      return (
        <ListItem
          role={7}
          line={`${item.held} ${item.symbol} held · ${item.confirmed} confirmed protected`}
          sub={'The stop order is waiting on the gateway.' + working}
        >
          <Btn label="Open the trade" action="openRun" style_="primary" arg={item.displayId} onClick={() => openRun(item.runId)} />
          <Btn
            label="Flatten position"
            action="flatten"
            style_="danger"
            arg={item.displayId}
            onClick={() => (accountId ? void openFlatten(accountId, journal ?? { run_id: item.runId }, item.held) : toast('Nothing to flatten.'))}
          />
        </ListItem>
      );
    }
    case 'mandate_paused':
      return (
        <ListItem role={0} line={`New entries are paused on “${item.name}”`} sub="The crew can research but cannot propose orders until you resume it.">
          <ResumeButton
            arg={item.mandateId}
            onResume={async () => {
              await api.setMandatePaused({ mandateId: item.mandateId }, { paused: false });
              await Promise.all([refetch(['mandates', 'summary']), onChanged?.()]);
            }}
          />
          <LinkTo label="Open mandates" route="mandates" />
        </ListItem>
      );
    case 'entries_paused':
      return (
        <ListItem role={0} line="New entries are paused on “All mandates”" sub="The crew can research but cannot propose orders until you resume it.">
          <ResumeButton
            onResume={async () => {
              await actions.setEntriesPaused(false);
              await Promise.all([refetch(['summary']), onChanged?.()]);
            }}
          />
          <LinkTo label="Open mandates" route="mandates" />
        </ListItem>
      );
    case 'models_staged':
      return (
        <ListItem role={4} line={stagedLine(item.staged)} sub="New runs keep using the published models until you test and publish.">
          <LinkTo label="Review model routing" route="models" style_="primary" />
        </ListItem>
      );
  }
}

/** Mock all-clear card: three branches (in play, closed and reconciled, quiet). */
export function AllClear() {
  const { runs, orders, summary, liveAccess, mode: env } = useStore();
  const liveHealth = useLiveHealth(env === 'live');
  const active: Run | undefined = (runs ?? []).find((r) => ACTIVE.includes(r.status));
  const symbol = useRunSymbol(active?.run_id) ?? '';
  const held = active ? (orders?.items.find((o) => o.run_id === active.run_id)?.shares_held ?? active.shares_held ?? 0) : 0;
  const copy = active
    ? symbol +
      ' is in play' +
      (held ? ' with ' + held + ' shares held' : ', the entry order is working') +
      '. The crew is managing it against the plan and will raise a hand here if a decision becomes yours.'
    : (summary?.closed_trades ?? 0) > 0
      ? 'The last trade is closed and reconciled at ' + smoney(summary!.net_trade_contribution) + ' after every cost. The crew is scanning for the next setup.'
      : 'No approvals are waiting and no shares are held.';
  return (
    <section className="card clear">
      <span className="pill mint">
        <Icon k="check" />
        All clear
      </span>
      <h2>Nothing needs you right now.</h2>
      <p className="muted" style={{ margin: '0 0 16px', maxWidth: '60ch' }}>
        {copy}
      </p>
      <div className="actions">
        {active ? (
          <Btn label="Watch the trade" action="openRun" style_="primary" arg={active.display_id} onClick={() => openRun(active.run_id)} />
        ) : (
          <Btn label="Start a research run" action="newRun" style_="primary" onClick={() => startRun(env === 'live', !!liveAccess?.live_ready, liveHealth?.live?.mode === 'exits_only')} />
        )}
        <LinkTo label="Open Agent Room" route="room" />
      </div>
    </section>
  );
}

function PollDeskStatus() {
  useDeskStatus();
  return null;
}

const FOCUSABLE = 'button:not([disabled]),a[href],input,select,textarea,[tabindex]:not([tabindex="-1"])';

export function Queue() {
  const { mode: env, runs, summary, deskStatus: status } = useStore();
  const real = summary?.workspace_kind === 'real';
  // real desk 6.1: a real desk polls its status (PollDeskStatus below); a demo desk reads it with the shell's polls only,
  // for the demo-on-real-install banner, so the demo Desk stays inside its request budget
  useLoad(real ? [] : ['deskStatus']);
  const q = useDeskQueue();
  const { items, guard } = q;
  const ui = useUi();
  const { index, step } = useDeskIndex(items, ui.runId);
  const item = items[index];
  const title = item ? deskItemTitle(item, env) : '';
  const box = useRef<HTMLDivElement>(null);
  // the element inside the queue that last had focus: when it leaves (or a nav button disables) focus moves on
  const lastFocus = useRef<HTMLElement | null>(null);

  // announce a change of the shown item or the queue emptying; never the first render
  const shown = guard === 'items' ? `${item?.key}|${index}|${items.length}` : guard === 'clear' ? 'clear' : null;
  const last = useRef<string | null | undefined>(undefined);
  useEffect(() => {
    if (shown === null) return;
    const before = last.current;
    last.current = shown;
    if (before === undefined || before === shown) return;
    if (shown === 'clear') announce('All clear. Nothing needs you right now.');
    else announce(`Needs you · ${index + 1} of ${items.length}: ${title}`);
  }, [shown, index, items.length, title]);

  // focus (B §7): a pressed nav button that disables hands focus to the other; an element that leaves (the nav, or
  // the button of an answered item) hands it to the first control of what is shown now
  useLayoutEffect(() => {
    const root = box.current;
    const last = lastFocus.current;
    if (!root || !last) return;
    const wasNav = last.classList.contains('rbtn');
    const gone = !last.isConnected || (wasNav && (last as HTMLButtonElement).disabled);
    if (!gone) return;
    const active = document.activeElement as HTMLElement | null;
    if (active && active !== document.body && active !== last && active.isConnected) return;
    lastFocus.current = null;
    const nav = wasNav ? [...root.querySelectorAll<HTMLButtonElement>('.qhead .rbtn')].find((b) => !b.disabled) : undefined;
    (nav ?? root.querySelector<HTMLElement>('.qitem ' + FOCUSABLE + ', section.card ' + FOCUSABLE))?.focus();
  });

  let main: React.ReactNode;
  if (guard === 'items' && item) {
    main = (
      <>
        <div className="qhead">
          <div>
            <span className="eyebrow" style={{ color: 'var(--violet-t)' }}>
              {`Needs you · ${index + 1} of ${items.length}`}
            </span>
            <h1 style={{ margin: '4px 0 0', fontSize: 24, fontWeight: 600, letterSpacing: '-.02em' }}>{title}</h1>
          </div>
          {items.length > 1 ? (
            <div className="actions">
              <button type="button" className="rbtn" data-do="deskNav" data-arg="-1" aria-label="Previous item" disabled={index === 0} onClick={() => step(-1)}>
                <Icon k="prev" />
              </button>
              <button
                type="button"
                className="rbtn"
                data-do="deskNav"
                data-arg="1"
                aria-label="Next item"
                disabled={index >= items.length - 1}
                onClick={() => step(1)}
              >
                <Icon k="next" />
              </button>
            </div>
          ) : null}
        </div>
        <QueueItemBody item={item} key={item.key} onChanged={q.reload} />
      </>
    );
  } else if (guard === 'clear')
    // real desk 6.2: on a real workspace with no run in flight the status card is the left card; a demo desk is unchanged
    main =
      real && status && !runs?.some((r) => !isTerminal(r.status)) ? <StatusCard status={status} /> : <AutoPanel fallback={<AllClear />} />;
  else if (guard === 'error') main = <Notice>{q.error}</Notice>;
  else if (guard === 'mismatch') main = <Notice>Something may need you. Refreshing…</Notice>;
  else
    main = (
      <section className="card pad">
        <Empty>Loading…</Empty>
      </section>
    );
  return (
    <div ref={box} onFocus={(e) => (lastFocus.current = e.target as HTMLElement)}>
      {real ? <PollDeskStatus /> : null}
      {main}
    </div>
  );
}
