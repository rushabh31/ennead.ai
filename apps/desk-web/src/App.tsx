/** The shell of the reference mock: rail, top bar, main, bottom nav, dialog host, hash routing. */
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { copy } from "./copy";
import { APP, names, route, type RouteKey } from "./routes";
import { screens } from "./screens";
import { SignedOut } from "./screens/desk/SignedOut";
import { closeDialog, DialogHost } from "./shell/dialog";
import {
  Fab,
  LiveHealthBanner,
  LiveStrip,
  LockedBanner,
  QuickNav,
  Rail,
  TopBar,
  useShellStatus,
} from "./shell/Nav";
import { openAsk } from "./shell/ask/AskDialog";
import { resetAskLog } from "./shell/ask/log";
import { banners, useBanners } from "./shell/status";
import { onCoolDown } from "./api/client";
import { openRunStream } from "./api/sse";
import { RECEIPT_KEYS, RECEIPT_PUBLISHED, useRun } from "./room/useRun";
import { trackStream } from "./state/streams";
import { LIVE_KEYS, useLiveWatch } from "./state/liveWatch";
import {
  ROUTE_KEYS,
  SETTLED_KEYS,
  SHELL_KEYS,
  SHELL_POLLED,
} from "./state/routeKeys";
import { StoreProvider, useStore, type StoreKey } from "./state/store";
import { BookBridge } from "./theme/BookBridge";
import { useBook } from "./theme/book";
import { useTheme } from "./theme/theme";

/**
 * The request budget (R5-7, FIX4-RATE): the server allows a tenant 240 reads a minute
 * (services/desk-api/src/ratelimit.rs). One idle screen stays within 40 a minute and a screen with a moving run within
 * 80 (guarded by src/__tests__/data/request-budget.test.tsx), so two busy tabs and a walk through the screens fit.
 *
 * What the screen on view shows is re-read every `IDLE_MS`; the chrome's summary and runs every `MOVING_MS` while a
 * run moves (its event stream tells the rest: status changes and fills re-read them at once, see room/useRun.ts).
 * Nothing is polled while the tab is hidden; coming back reads only what is older than its pace.
 */
export const IDLE_MS = 15_000;
export const MOVING_MS = 10_000;
/** a failed read (unreachable, 429 after its Retry-After, 5xx) is tried again this soon */
export const RETRY_MS = 5_000;
/** how often the live book re-reads `me` and `liveAccess` */
const LIVE_POLL_MS = 15_000;
const MOVING = ["Researching", "Accepted", "Partial fill", "Open", "Exiting"];

const PASSIVE = { passive: true };
const MAX_WATCHED_STREAMS = 3;
/** Follows one run's event stream without taking part in its toasts (shared with any screen showing the run). */
function Follow({ runId }: { runId: string }) {
  useRun(runId, true, 0, PASSIVE);
  return null;
}

/**
 * A closed run whose receipt is still provisional (a fee or model invoice pending): its stream stays open for
 * `receipt.published` alone (the run's own feed closes once the run is complete), so the archive, the journal's pills,
 * Performance and the summary follow the final revision when it is booked. A final receipt closes it.
 */
function FollowReceipt({ runId }: { runId: string }) {
  const store = useStore();
  const invalidate = useRef(store.invalidate ?? store.refetch);
  invalidate.current = store.invalidate ?? store.refetch;
  const env = store.mode;
  useEffect(() => {
    const timers: ReturnType<typeof setTimeout>[] = [];
    const off = trackStream(
      openRunStream(
        runId,
        0,
        {
          onEvent: (event) => {
            const e = event as {
              type?: string;
              payload?: { revision?: unknown };
            };
            if (e.type !== RECEIPT_PUBLISHED) return;
            // the receipt is listed as provisional, so revision 1 is what is shown: only a later revision changes
            // anything (the stream replays the run's history from seq 0, earlier publications included)
            const revision = Number(e.payload?.revision);
            if (Number.isInteger(revision) && revision > 1)
              void invalidate.current(RECEIPT_KEYS, env);
          },
          onClock: () => {},
          onRun: () => {},
          onConnection: () => {},
          onReset: () => {},
          // the stream ended with the receipt still provisional (this watcher goes when it turns final): read the
          // receipts again a few times, through the store's fresh-gated invalidation
          onEnd: () => {
            for (const wait of [1_000, 3_000, 8_000])
              timers.push(
                setTimeout(
                  () => void invalidate.current(RECEIPT_KEYS, env),
                  wait,
                ),
              );
          },
        },
        env,
      ),
    );
    return () => {
      timers.forEach(clearTimeout);
      off();
    };
  }, [runId, env]);
  return null;
}

/**
 * Every moving run of the book on screen keeps its event stream open whatever the screen (one stream per run and book,
 * shared with the Room): its fills, orders, exits and status changes invalidate the summary, journal and runs at once
 * (room/useRun.ts), so Positions & orders, the desk, Safety controls and the chrome follow the event, not the next poll.
 */
function RunWatch({
  runIds,
  provisional,
}: {
  runIds: string[];
  provisional: string[];
}) {
  return (
    <>
      {runIds.map((id) => (
        <Follow key={id} runId={id} />
      ))}
      {provisional.map((id) => (
        <FollowReceipt key={"r" + id} runId={id} />
      ))}
    </>
  );
}

function Shell() {
  const store = useStore();
  const { mode, prefs, me, runs, unauthorized } = store;
  const { env } = useBook();
  const { theme, setTheme } = useTheme();
  const status = useShellStatus();
  const [current, setCurrent] = useState<RouteKey>(route);
  const main = useRef<HTMLElement>(null);

  // the listeners are registered once for the life of the app; `refetch` changes identity, so it is read through a ref
  // Ctrl/Cmd+K opens Ask the desk (mock: clicks the first [data-do=search]): a layout effect with no dependencies, so the listener exists from the first commit (before the first
  // paint) and is never re-registered; a passive effect can lag behind the paint under load.
  useLayoutEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        if (!document.querySelector<HTMLDialogElement>("#dialog")?.open)
          openAsk();
      }
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, []);
  useEffect(() => {
    const onHash = () => {
      closeDialog();
      setCurrent(route());
      window.scrollTo(0, 0);
      main.current?.focus({ preventScroll: true });
    };
    // following a link closes the dialog, even to the current screen
    const onClick = (e: MouseEvent) => {
      if ((e.target as Element).closest?.('a[href^="#"]')) closeDialog();
    };
    window.addEventListener("hashchange", onHash);
    document.addEventListener("click", onClick);
    return () => {
      window.removeEventListener("hashchange", onHash);
      document.removeEventListener("click", onClick);
    };
  }, []);

  // the screen on view: read what it shows unless it was read within the freshness window, and poll it while shown
  const ensureRef = useRef(store.ensure);
  ensureRef.current = store.ensure;
  const { watch } = store;
  useEffect(() => {
    if (unauthorized) return;
    void ensureRef.current?.(ROUTE_KEYS[current]);
    return watch?.(ROUTE_KEYS[current]);
  }, [current, mode, unauthorized, watch]);

  // the server lets a session hold 8 streams: the shell keeps at most 3 + 3 (the Room and a receipt dialog take the rest),
  // so a book with many moving runs or provisional receipts never earns 429s on its own stream opens
  const movingIds = (runs ?? [])
    .filter((r) => MOVING.includes(r.status))
    .map((r) => r.run_id);
  const moving = movingIds.length > 0;
  // closed runs whose receipt is still provisional, as far as the receipts read knows
  const provisionalIds = (store.receipts ?? [])
    .filter((r) => r.receipt_status === "provisional")
    .map((r) => r.run_id)
    .slice(0, MAX_WATCHED_STREAMS);
  const live = mode === "live";
  const pollRef = useRef({
    moving,
    live,
    errors: store.errors,
    watched: store.watched,
    lastLive: 0,
  });
  pollRef.current = {
    ...pollRef.current,
    moving,
    live,
    errors: store.errors,
    watched: store.watched,
  };
  const failing = Object.keys(store.errors ?? {}).length > 0;
  useEffect(() => {
    if (unauthorized) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const tick = () => {
      clearTimeout(timer);
      const p = pollRef.current;
      const ensure = ensureRef.current;
      if (ensure && document.visibilityState !== "hidden") {
        const shown = (p.watched?.() ?? []).filter(
          (k) => !SETTLED_KEYS.includes(k) || p.errors?.[k],
        );
        const failed = (Object.keys(p.errors ?? {}) as StoreKey[]).filter(
          (k) => shown.includes(k) || SHELL_KEYS.includes(k),
        );
        // the chrome follows a moving run faster; everything else at the idle pace; a failed read at once
        // the chrome's summary and runs are read on every tick (sharing a read in flight), so they are never older
        // than one pace; what the screen shows is read when older than the idle pace
        // (while a run moves its stream re-reads them on every event: a read from the last half pace is not repeated)
        void ensure(SHELL_POLLED, undefined, p.moving ? MOVING_MS / 2 : 1);
        void ensure(
          shown.filter((k) => !SHELL_POLLED.includes(k)),
          undefined,
          IDLE_MS - 500,
        );
        // on the live book the lock can change elsewhere (expiry, a revoke in another tab): a slow beat of its own
        if (p.live && Date.now() - p.lastLive >= LIVE_POLL_MS - 500) {
          p.lastLive = Date.now();
          void ensure(LIVE_KEYS, undefined, LIVE_POLL_MS - 500);
        }
        if (failed.length) void ensure(failed, undefined, RETRY_MS);
      }
      timer = setTimeout(
        tick,
        p.errors && Object.keys(p.errors).length
          ? RETRY_MS
          : p.moving
            ? MOVING_MS
            : IDLE_MS,
      );
    };
    timer = setTimeout(tick, failing ? RETRY_MS : moving ? MOVING_MS : IDLE_MS);
    // back on the tab, or the server's Retry-After has passed: read what went stale meanwhile
    const onVisible = () => document.visibilityState === "visible" && tick();
    document.addEventListener("visibilitychange", onVisible);
    const offCool = onCoolDown(() => tick());
    return () => {
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", onVisible);
      offCool();
    };
  }, [unauthorized, moving, live, failing]);
  useLiveWatch();

  useEffect(() => {
    document.title = names[current] + " · " + APP;
  }, [current]);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);

  // the workspace preference is the source of truth; localStorage only paints the first frame
  const savedTheme = prefs?.theme;
  useEffect(() => {
    if (savedTheme === "light" || savedTheme === "dark") setTheme(savedTheme);
  }, [savedTheme, setTheme]);

  useEffect(() => {
    document.body.classList.toggle("is-live", env === "live");
    return () => document.body.classList.remove("is-live");
  }, [env]);

  const compact = prefs?.density === "Compact";
  useEffect(() => {
    document.body.classList.toggle("compact", compact);
  }, [compact]);

  useBanners(unauthorized ? [] : banners(store));
  // signed out: the Ask thread goes with the session
  useEffect(() => {
    if (unauthorized) resetAskLog();
  }, [unauthorized]);

  const Screen = screens[current];
  const workspace =
    prefs?.workspace_name ?? me?.workspace_name ?? copy.shell.workspace;

  return (
    <>
      <a
        className="skip"
        href="#main"
        onClick={(e) => {
          // "#main" is not a route: move focus instead of falling back to the desk
          e.preventDefault();
          main.current?.focus();
        }}
      >
        {copy.shell.skip}
      </a>
      <div className="shell">
        <aside className="rail" id="nav" aria-label={copy.shell.mainNav}>
          <Rail current={current} pending={status.pending} />
        </aside>
        <div className="work">
          <LiveStrip />
          <TopBar current={current} status={status} workspace={workspace} />
          <main id="main" tabIndex={-1} ref={main}>
            {unauthorized ? (
              <SignedOut />
            ) : (
              <>
                <LockedBanner current={current} />
                <LiveHealthBanner />
                <Screen key={mode} />
              </>
            )}
          </main>
        </div>
      </div>
      <nav className="bottomnav" id="quicknav" aria-label={copy.shell.quickNav}>
        <QuickNav current={current} pending={status.pending} />
      </nav>
      <Fab />
      <dialog id="dialog" aria-labelledby="dialogTitle">
        <div className="cardhead">
          <h2 id="dialogTitle" />
          <button
            type="button"
            className="iconbtn"
            data-do="close"
            aria-label={copy.shell.closeDialog}
            onClick={closeDialog}
          >
            <span className="ico" aria-hidden="true">
              <svg viewBox="0 0 24 24">
                <path d="M6 6l12 12M18 6L6 18" />
              </svg>
            </span>
          </button>
        </div>
        <div id="dialogBody" className="pad" />
      </dialog>
      <div id="toast" className="toast" role="status" hidden />
      <div id="announce" className="sr" aria-live="polite" />
      <DialogHost />
      {unauthorized ? null : (
        <RunWatch
          key={mode}
          runIds={movingIds.slice(0, MAX_WATCHED_STREAMS)}
          provisional={provisionalIds}
        />
      )}
    </>
  );
}

export default function App() {
  return (
    <StoreProvider keys={SHELL_KEYS}>
      <BookBridge />
      <Shell />
    </StoreProvider>
  );
}
