/**
 * Departures shell. FROZEN: owned by the lead. Screens render inside <main>.
 * Same route keys, store, polling and controls as the old shell (src/App.tsx); new look.
 */
import { useCallback, useEffect, useRef, useState } from 'react';
import { api, type Schemas } from '../../src/api/client';
import { copy } from '../../src/copy';
import { names, route, type RouteKey } from '../../src/routes';
import { accountStatus, banners } from '../../src/shell/status';
import { toast } from '../../src/shell/toast';
import { useStore, type StoreKey } from '../../src/state/store';
import { Actions, Button, Dialog, Input, Notice, Pill, Row } from '../design/primitives';
import { screenFor } from '../screens/registry';
import './shell.css';
import { IconChevronDown, IconMoon, IconSearch, IconSun } from './icons';

export const BRAND = 'Agent Desk'; // placeholder until the owner names the product
const PRIMARY: RouteKey[] = ['desk', 'opportunities', 'room', 'orders', 'receipts', 'mandates'];
const MORE: RouteKey[] = ['studio', 'strategies', 'lab', 'performance', 'providers', 'brokers', 'settings', 'audit'];
const PHONE: RouteKey[] = ['desk', 'room', 'orders'];
const LIVE_ROUTES: RouteKey[] = ['brokers', 'settings', 'providers'];
const POLLED: StoreKey[] = ['summary', 'mandates', 'runs', 'candidates', 'activity'];
const MOVING = ['Researching', 'Accepted', 'Partial fill', 'Open', 'Exiting'];

function useRoute(): RouteKey {
  const [current, setCurrent] = useState<RouteKey>(route);
  useEffect(() => {
    const on = () => {
      setCurrent(route());
      window.scrollTo(0, 0);
    };
    window.addEventListener('hashchange', on);
    return () => window.removeEventListener('hashchange', on);
  }, []);
  return current;
}

/** Pause/resume new exposure and flatten, with the same calls as the old exposure card. */
function Controls({ compact = false }: { compact?: boolean }) {
  const { accountId, mode, refetch } = useStore();
  const [paused, setPaused] = useState<boolean | undefined>();
  const [plan, setPlan] = useState<Schemas['FlattenPlan'] | null>(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(async () => {
    if (!accountId) return;
    try {
      const j = await api.listOrders({ accountId });
      setPaused(j.account.paused);
    } catch {
      setPaused(undefined);
    }
  }, [accountId]);
  useEffect(() => void load(), [load]);

  if (!accountId || mode !== 'paper') return null;
  const run = async (action: () => Promise<unknown>, done?: string) => {
    setBusy(true);
    try {
      await action();
      if (done) toast(done);
    } catch (e) {
      toast((e as Error).message || copy.common.requestFailed);
    }
    await load();
    await refetch(['summary', 'runs']);
    setBusy(false);
  };

  return (
    <>
      <Button
        size={compact ? 'sm' : 'md'}
        busy={busy}
        onClick={() =>
          run(async () => {
            setPlan(await api.previewFlatten({ accountId }, {}));
          })
        }
      >
        {copy.exposure.flatten}
      </Button>
      <Button
        kind="primary"
        size={compact ? 'sm' : 'md'}
        busy={busy}
        disabled={paused === undefined}
        onClick={() =>
          run(() =>
            paused
              ? api.resumeAccount({ accountId }, { reason: copy.exposure.resumeReason })
              : api.pauseAccount({ accountId }, { reason: copy.exposure.pauseReason }),
          )
        }
      >
        {paused ? copy.exposure.resume : 'Pause agents'}
      </Button>
      <Dialog open={!!plan} title={copy.exposure.flattenTitle} onClose={() => setPlan(null)}>
        {plan ? (
          <>
            {plan.lines.length ? (
              plan.lines.map((l) => <Row key={l.instrument_id} l={l.instrument_id} r={copy.exposure.flattenSell(l.sell_qty, l.held_qty)} />)
            ) : (
              <p style={{ color: 'var(--ink-2)' }}>{copy.exposure.flattenEmpty}</p>
            )}
            <Row l={copy.exposure.flattenCancels} r={plan.cancels.length} />
            {plan.blocked_reasons.map((r) => (
              <Notice key={r} tone="loss">
                {r}
              </Notice>
            ))}
            {plan.blocked_reasons.length ? null : (
              <Actions>
                <Button onClick={() => setPlan(null)}>Keep positions</Button>
                <Button
                  kind="danger"
                  busy={busy}
                  onClick={() =>
                    run(async () => {
                      await api.executeFlatten({ accountId: plan.account_id }, { plan_digest: plan.plan_digest, reason: copy.exposure.flattenReason });
                      setPlan(null);
                    }, copy.exposure.flattenSent)
                  }
                >
                  {copy.exposure.confirm}
                </Button>
              </Actions>
            )}
          </>
        ) : null}
      </Dialog>
    </>
  );
}

function ModePill() {
  const store = useStore();
  const [open, setOpen] = useState(false);
  const status = accountStatus(store);
  const pick = (m: 'paper' | 'live') => {
    store.setMode(m);
    setOpen(false);
    location.hash = 'desk';
  };
  return (
    <>
      <button type="button" className="v2-mode" title={status} aria-description={status} onClick={() => setOpen(true)}>
        <Pill tone={store.mode === 'paper' ? 'plan' : 'loss'}>{store.mode === 'paper' ? 'Paper' : 'Live preview'}</Pill>
      </button>
      <Dialog open={open} title={copy.shell.chooseWorkspace} onClose={() => setOpen(false)}>
        <p>{copy.shell.chooseWorkspaceText}</p>
        <Actions>
          <Button onClick={() => pick('live')}>{copy.shell.pickLive}</Button>
          <Button kind="primary" onClick={() => pick('paper')}>
            {copy.shell.pickPaper}
          </Button>
        </Actions>
      </Dialog>
    </>
  );
}

function QuickSearch({ open, onClose }: { open: boolean; onClose: () => void }) {
  const [q, setQ] = useState('');
  const all = [...PRIMARY, ...MORE];
  const hits = all.filter((k) => names[k].toLowerCase().includes(q.toLowerCase()));
  return (
    <Dialog open={open} title={copy.shell.goTo} onClose={onClose}>
      <Input autoFocus placeholder={copy.shell.searchPlaceholder} value={q} onChange={(e) => setQ(e.target.value)} aria-label={copy.shell.searchScreens} />
      <ul className="v2-hits">
        {hits.length ? (
          hits.map((k) => (
            <li key={k}>
              <a href={'#' + k} onClick={onClose}>
                {names[k]}
              </a>
            </li>
          ))
        ) : (
          <li style={{ color: 'var(--ink-2)' }}>{copy.shell.noScreens}</li>
        )}
      </ul>
    </Dialog>
  );
}

export function Shell() {
  const store = useStore();
  const { mode, prefs, refetch, runs, unauthorized } = store;
  const current = useRoute();
  const [more, setMore] = useState(false);
  const [search, setSearch] = useState(false);
  const main = useRef<HTMLElement>(null);

  useEffect(() => {
    setMore(false);
    void refetch(POLLED);
    main.current?.focus({ preventScroll: true });
    document.title = names[current] + ' · ' + BRAND;
  }, [current, refetch]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setSearch(true);
      }
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, []);

  // the server owns the clock: follow it closely while a run is moving
  const pace = runs?.some((r) => MOVING.includes(r.status)) ? 1800 : 15_000;
  useEffect(() => {
    if (unauthorized) return;
    const timer = setInterval(() => void refetch(POLLED), pace);
    return () => clearInterval(timer);
  }, [pace, refetch, unauthorized]);

  // night is the product's world; the day board is a per-browser choice (no server preference yet)
  const [theme, setTheme] = useState(() => (localStorage.getItem('desk-theme') === 'day' ? 'day' : 'night'));
  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    localStorage.setItem('desk-theme', theme);
  }, [theme]);
  const compact = prefs?.density === 'Compact';
  useEffect(() => {
    document.documentElement.dataset.density = compact ? 'compact' : 'comfortable';
  }, [compact]);

  const blocked = mode === 'live' && !LIVE_ROUTES.includes(current);
  const Screen = screenFor(blocked ? 'live' : current);
  const notes = unauthorized ? [] : banners(store);

  return (
    <>
      <a className="d-sr" href="#v2-main">
        {copy.shell.skip}
      </a>
      <header className="v2-top">
        <a className="v2-brand" href="#desk">
          {BRAND}
        </a>
        <nav className="v2-tabs" aria-label={copy.shell.mainNav}>
          {PRIMARY.map((k) => (
            <a key={k} href={'#' + k} aria-current={k === current ? 'page' : undefined}>
              {names[k]}
            </a>
          ))}
          <div className="v2-more">
            <button type="button" aria-expanded={more} aria-haspopup="true" aria-current={MORE.includes(current) ? 'page' : undefined} onClick={() => setMore((m) => !m)}>
              {copy.shell.more} <IconChevronDown />
            </button>
            {more ? (
              <ul>
                {MORE.map((k) => (
                  <li key={k}>
                    <a href={'#' + k} aria-current={k === current ? 'page' : undefined}>
                      {names[k]}
                    </a>
                  </li>
                ))}
              </ul>
            ) : null}
          </div>
        </nav>
        <div className="v2-tools">
          <Button kind="ghost" size="sm" aria-label={copy.shell.searchScreens} onClick={() => setSearch(true)}>
            <IconSearch /> <span className="v2-hide-sm">{copy.shell.search}</span>
          </Button>
          <Button
            kind="ghost"
            size="sm"
            aria-label={theme === 'night' ? 'Switch to the light theme' : 'Switch to the dark theme'}
            onClick={() => setTheme((t) => (t === 'night' ? 'day' : 'night'))}
          >
            {theme === 'night' ? <IconSun /> : <IconMoon />}
          </Button>
          <ModePill />
          <span className="v2-hide-sm v2-controls">
            <Controls />
          </span>
        </div>
      </header>
      <main id="v2-main" ref={main} tabIndex={-1} className="v2-main">
        {notes.map((n) => (
          <Notice key={n} tone="plan">
            {n}
          </Notice>
        ))}
        {unauthorized ? <Notice tone="plan">{copy.shell.signIn}</Notice> : <Screen key={mode} />}
      </main>
      <nav className="v2-bottom" aria-label={copy.shell.quickNav}>
        {PHONE.map((k) => (
          <a key={k} href={'#' + k} aria-current={k === current ? 'page' : undefined}>
            {copy.shell.quick[k as keyof typeof copy.shell.quick]}
          </a>
        ))}
        <button type="button" onClick={() => setSearch(true)}>
          {copy.shell.more}
        </button>
      </nav>
      <div className="v2-phone-controls">
        <Controls compact />
      </div>
      <QuickSearch open={search} onClose={() => setSearch(false)} />
      <div id="toast" role="status" aria-live="polite" hidden />
    </>
  );
}
