/** The shell chrome of the reference mock: rail, top bar, bottom navigation and their dialogs. */
import { Fragment, type ReactNode } from 'react';
import { api } from '../api/client';
import { useRun } from '../room/useRun';
import { copy } from '../copy';
import { groups, names, quick, type RouteKey } from '../routes';
import { getHealthReport } from '../screens/admin/data';
import { useActions } from '../state/actions';
import { useSharedRead } from '../state/reads';
import { useStore } from '../state/store';
import { useBook, type Book } from '../theme/book';
import { useTheme } from '../theme/theme';
import { Brand, Icon, Mark, Notice, type CrewState } from '../ui/primitives';
import { openAsk } from './ask/AskDialog';
import { announce } from './announce';
import { openDialog } from './dialog';
import { toast } from './toast';

/**
 * What the chrome shows beyond routing. `crew` null means "no run to read": every dot is lit.
 * `clock` is the server's clock (summary `clock_now`) as an ISO timestamp, null until the summary is loaded.
 */
export interface ShellStatus {
  pending: number;
  crew: readonly CrewState[] | null;
  clock: string | null;
}

/**
 * Reads the chrome status from the store: decisions waiting = summary.pending_approvals, the crew from the
 * current run's snapshot (the newest run of the book, as the reference's `currentRun()`), the clock from the server.
 * The crew comes from the run's shared feed (one snapshot read and one stream per run, R5-7), not from a read per
 * poll of the server clock.
 */
export function useShellStatus(): ShellStatus {
  const { summary, runs } = useStore();
  const runId = runs?.[0]?.run_id;
  const { room } = useRun(runId, !!runId, 0, PASSIVE);
  const crew = room ? [...(room.crew ?? [])].sort((x, y) => x.role - y.role).map((c) => c.state as CrewState) : null;
  return {
    pending: summary?.pending_approvals ?? 0,
    crew: runId && room ? crew : null,
    clock: summary?.clock_now ?? null,
  };
}
const PASSIVE = { passive: true };

/* ---------- rail ---------- */

export function Rail({ current, pending }: { current: RouteKey; pending: number }) {
  const { me } = useStore();
  return (
    <>
      <a className="brand" href="#desk" aria-label={copy.shell.brandHome}>
        <Brand />
      </a>
      <nav aria-label={copy.shell.screens}>
        {groups.map(([group, items]) => (
          <Fragment key={group}>
            <div className="navgroup">{group}</div>
            {items.map((x) => (
              <a key={x} className="navlink" href={'#' + x} title={names[x]} aria-current={current === x ? 'page' : undefined}>
                <Icon k={x} />
                <span className="navlabel">{names[x]}</span>
                {x === 'room' && pending ? (
                  <span className="count" aria-label={pending + ' waiting'}>
                    {pending}
                  </span>
                ) : null}
              </a>
            ))}
          </Fragment>
        ))}
      </nav>
      <div className="acct">
        <div className="avatar" aria-hidden="true">
          {me?.user.initials ?? copy.shell.initials}
        </div>
        <div>
          {me?.user.display_name ?? copy.shell.user}
          <small>{copy.shell.install}</small>
        </div>
      </div>
    </>
  );
}

/* ---------- top bar ---------- */

const THEME_ICON = {
  light: 'M12 3a9 9 0 1 0 9 9 7 7 0 0 1-9-9z',
  dark: 'M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8z M12 2v3 M12 19v3 M2 12h3 M19 12h3 M5 5l2 2 M17 17l2 2 M19 5l-2 2 M7 17l-2 2',
} as const;

const etClock = (d: Date): string =>
  new Intl.DateTimeFormat('en-US', { hour: '2-digit', minute: '2-digit', hour12: false, timeZone: 'America/New_York' }).format(d);

/** The server clock in New York time (the reference prints the run clock, e.g. "10:10 ET"). */
function ClockChip({ clock }: { clock: string | null }) {
  const at = clock ? new Date(clock) : null;
  return (
    <span className="chip hide-sm">
      <span className="dot live" style={{ color: 'var(--green)' }} />
      {(at && !Number.isNaN(at.getTime()) ? etClock(at) : '--:--') + ' ET'}
    </span>
  );
}

export function switchEnv(book: Book, next: 'paper' | 'live'): void {
  if (next === book.env) return;
  book.setEnv(next);
  announce('Switched to the ' + next + ' book');
  toast(next === 'live' ? copy.shell.toastLive : copy.shell.toastPaper);
}

export function TopStats({ pending, crew, clock }: ShellStatus) {
  const book = useBook();
  const { theme, setTheme } = useTheme();
  const { prefs } = useStore();
  const actions = useActions();
  const live = book.env === 'live';
  const working = crew ? crew.filter((s) => s === 'think' || s === 'tool').length : 0;
  const next = theme === 'light' ? 'dark' : 'light';
  // the screen changes at once; the workspace preference makes it follow the user (localStorage is only a first-paint cache)
  const toggle = () => {
    setTheme(next);
    // when the preferences could not be read, the save reads them first; a failed save says so
    void actions.setTheme(next).catch((error: Error) => toast(error.message));
  };
  return (
    <>
      {pending ? (
        <a className="chip attn hide-sm" href="#room">
          <Icon k="spark" />
          <b>{pending}</b>
          {' decision' + (pending > 1 ? 's' : '') + ' waiting'}
        </a>
      ) : null}
      <a className="crew hide-sm" href="#room" aria-label={'Agent crew: ' + working + ' working. Open Agent Room'}>
        <Mark states={crew} />
        {working ? working + ' working' : copy.shell.crewOnWatch}
      </a>
      <ClockChip clock={clock} />
      <button
        type="button"
        className="iconbtn"
        data-do="theme"
        aria-label={'Switch to ' + next + ' theme'}
        title={'Switch to ' + next + ' theme'}
        onClick={toggle}
      >
        <span className="ico" aria-hidden="true">
          <svg viewBox="0 0 24 24">
            <path d={THEME_ICON[theme]} />
          </svg>
        </span>
      </button>
      <div className="envsw" role="group" aria-label={copy.shell.environment}>
        <button type="button" data-do="env" data-arg="paper" aria-pressed={!live} onClick={() => switchEnv(book, 'paper')}>
          <Icon k="shield" />
          {copy.shell.paper}
        </button>
        <button type="button" className="lv" data-do="env" data-arg="live" aria-pressed={live} onClick={() => switchEnv(book, 'live')}>
          <Icon k="live" />
          {copy.shell.live}
        </button>
      </div>
    </>
  );
}

export function TopBar({ current, status, workspace }: { current: RouteKey; status: ShellStatus; workspace: string }) {
  return (
    <header className="top">
      <a className="mbrand" id="mbrand" href="#desk" aria-label={copy.shell.mbrandHome}>
        <Brand />
      </a>
      <div className="crumb">
        <span id="space">{workspace}</span>
        <span aria-hidden="true">/</span>
        <b id="crumb">{names[current]}</b>
      </div>
      <button type="button" className="cmd" data-do="search" onClick={(e) => openAsk(e.currentTarget)}>
        <Icon k="search" />
        {copy.ask.button}
        <kbd>{copy.shell.shortcut}</kbd>
      </button>
      <div className="topright" id="topstats">
        <TopStats {...status} />
      </div>
    </header>
  );
}

/* ---------- live strip and locked banner ---------- */

/** "16:00 ET" (today) or "Nov 27, 16:00 ET" of an expiry; time only */
function expiryLabel(at: string): string {
  const d = new Date(at);
  if (Number.isNaN(d.getTime())) return '';
  const zone = 'America/New_York';
  const day = (x: Date) => x.toLocaleDateString('en-US', { timeZone: zone });
  const time = etClock(d) + ' ET';
  return day(d) === day(new Date()) ? time : d.toLocaleDateString('en-US', { month: 'short', day: 'numeric', timeZone: zone }) + ', ' + time;
}

export function LiveStrip() {
  const { env, liveArmed } = useBook();
  const { liveAccess } = useStore();
  // armed (not in the reference, which never arms): say when the live authority runs out (R5-5)
  const expires = liveArmed && liveAccess?.authority_expires_at ? expiryLabel(liveAccess.authority_expires_at) : '';
  return (
    <div id="livestrip">
      {env === 'live' ? (
        <div className="livestrip">
          <Icon k="live" />
          <b>{copy.shell.liveStripWord}</b>
          <span>{copy.shell.liveStrip + (expires ? ' Live authority expires ' + expires + '.' : '')}</span>
        </div>
      ) : null}
    </div>
  );
}

/**
 * Shown above every screen except Live access while the live book is selected and not armed. When something concrete
 * holds the book shut after it was set up (the operator flag, a revoke, an expired authority), the body is the server's
 * reason (R5-5); the ordinary not-yet-set-up state keeps the reference wording. Without live-access data (not read yet,
 * or the read failed and nothing was read before) the state is unknown: the banner says so and never asks to finish a
 * setup that may be done; the shell retries the read within seconds (App.tsx `RETRY_MS`). After a failed re-read the
 * last known state stands.
 */
/**
 * Live-state notices from the health report's `live` block, shown above every screen of the live book. Venue break and
 * stale worker: entries blocked, exits still route. Exits-only: live is off but a position is being closed. Testkit build:
 * the venue is a local stub. Nothing shows when the block is absent or healthy.
 */
export function LiveHealthBanner() {
  const { env } = useBook();
  const health = useSharedRead(env === 'live' ? 'health-report:live' : undefined, getHealthReport, 15_000);
  const liveId = useStore().accountIds.live;
  // Warning-level breaks are not in the health block: read the live account's open breaks (never guessed when unreadable).
  const breaks = useSharedRead(
    env === 'live' && liveId ? 'breaks:live:' + liveId : undefined,
    () => api.listAccountBreaks({ accountId: liveId!, status: 'open' }),
    15_000,
  ).data?.items;
  const live = health.data?.live;
  if (env !== 'live' || !live) return null;
  const when = (at: string) => (expiryLabel(at) ? ' Seen ' + expiryLabel(at) + '.' : '');
  const items: ReactNode[] = [];
  if (live.mode === 'exits_only') items.push(<Notice key="x" cls="warn">{copy.shell.liveExitsOnly}</Notice>);
  if (live.venue_break) {
    const k = live.venue_break.kind;
    const lead =
      k === 'unprotected_position' ? copy.shell.liveUnprotected : k === 'live_baseline_drift' ? copy.shell.liveBaselineDrift : copy.shell.liveVenueNotReady;
    items.push(
      <Notice key="b" cls="warn">
        {lead} {live.venue_break.detail}.{when(live.venue_break.opened_at)}
      </Notice>,
    );
  }
  if (breaks?.some((b) => b.kind === 'foreign_holding'))
    items.push(<Notice key="f" cls="warn">{copy.shell.liveForeignHolding}</Notice>);
  if (live.mode !== 'exits_only' && breaks?.some((b) => b.kind === 'live_exposure_flag_off'))
    items.push(<Notice key="o" cls="warn">{copy.shell.liveExposureFlagOff}</Notice>);
  if (!live.venue_break && live.mode === 'full' && live.operator_enabled && live.worker_healthy === false)
    items.push(<Notice key="w" cls="warn">{copy.shell.liveVenueNotReady}</Notice>);
  if (live.live_ready && health.data?.egress?.live === 'disabled')
    items.push(<Notice key="e" cls="warn">{copy.shell.liveEgressOff}</Notice>);
  if (live.build === 'testkit') items.push(<Notice key="t" cls="warn">{copy.shell.liveTestBuild}</Notice>);
  return items.length ? <div id="livehealth">{items}</div> : null;
}

export function LockedBanner({ current }: { current: RouteKey }) {
  const { env, liveArmed } = useBook();
  const { liveAccess: a, errors } = useStore();
  if (env !== 'live' || liveArmed || current === 'golive') return null;
  const concrete = !!a?.blocked_reason && !a.live_ready && (!a.operator_enabled || !!a.revoked_at || a.unlocked || a.steps.some((s) => s.key === 'unlock' && !!s.unlocked_at));
  return (
    <div className="attn-item">
      <Icon k="lock" />
      <div className="t">
        <b>{copy.shell.lockedTitle}</b>
        <span>{!a ? (errors?.liveAccess ? copy.common.unknownLive : copy.common.readingLive) : concrete ? a.blocked_reason : copy.shell.lockedBody}</span>
      </div>
      <a className="btn primary" href="#golive">
        {copy.shell.lockedCta}
      </a>
    </div>
  );
}

/* ---------- bottom navigation ---------- */

export function QuickNav({ current, pending }: { current: RouteKey; pending: number }) {
  const inQuick = quick.some(([k]) => k === current);
  return (
    <>
      {quick.map(([key, label]) => (
        <a key={key} href={'#' + key} aria-current={current === key ? 'page' : undefined}>
          <Icon k={key} />
          {label}
          {key === 'room' && pending ? <span className="badge">{pending}</span> : null}
        </a>
      ))}
      <button type="button" data-do="more" aria-current={inQuick ? undefined : 'page'} onClick={openMore}>
        <Icon k="menu" />
        {copy.shell.more}
      </button>
    </>
  );
}

/* ---------- dialogs ---------- */

function MoreDialog() {
  return (
    <>
      {groups.map(([group, items]) => (
        <Fragment key={group}>
          <div className="eyebrow" style={{ margin: '12px 0 4px' }}>
            {group}
          </div>
          {items.map((x) => (
            <a key={x} className="palitem" href={'#' + x}>
              <Icon k={x} />
              {names[x]}
            </a>
          ))}
        </Fragment>
      ))}
    </>
  );
}

export const openMore = () => openDialog(copy.shell.allScreens, <MoreDialog />);

/* ---------- Ask the desk entry on phones (v8) ---------- */

const FAB_ICON = 'M4 5h16v11H10l-5 4v-4H4z M8.5 10.5h.01 M12 10.5h.01 M15.5 10.5h.01';

/**
 * The floating "Ask the desk" button (v8 `.fab`), placed after the bottom nav, outside `.shell`. The stylesheet alone
 * shows it as a labelled pill on desktop and a 52px circle on phones, where it is the only entry point to Ask.
 */
export function Fab() {
  return (
    <button type="button" className="fab" data-do="search" aria-label={copy.ask.button} onClick={(e) => openAsk(e.currentTarget)}>
      <span className="ico" aria-hidden="true">
        <svg viewBox="0 0 24 24">
          <path d={FAB_ICON} />
        </svg>
      </span>
      <span className="lbl">{copy.ask.button}</span>
    </button>
  );
}
