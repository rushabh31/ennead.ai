/**
 * Ennead_10 `autoPanel(r)`: the Desk's left card when nothing needs the person. A pill for the authority, a live pill,
 * a headline that depends on the run's status, the latest event, the phase steps, the limits the crew cannot cross and
 * the buttons. Every figure is server data the Desk already reads (run, snapshot, mandate, receipts): no arithmetic.
 */
import { Fragment, useMemo, type ReactNode } from 'react';
import type { Schemas } from '../../api/client';
import { showReceipt } from '../../components/ReceiptDialog';
import { selectRunId, useUi } from '../../room/uiState';
import { useRun } from '../../room/useRun';
import { actorOf, normalize } from '../../room/data';
import { isTerminal } from '../../room/model';
import { toast } from '../../shell/toast';
import { useLoad } from '../../state/hooks';
import { useStore } from '../../state/store';
import { useLiveHealth } from '../admin/data';
import { money, smoney } from '../../ui/format';
import { Btn, Icon, LinkTo, agentColor } from '../../ui/primitives';
import { openFlatten } from '../book/FlattenDialog';
import { openMandateForm, setMandateAuthority } from '../book/MandateForm';
import { isNeg, openRun, startRun } from './data';

type Mandate = Schemas['Mandate'];

export const TOGGLE_TO_AUTO = 'Let the crew trade on its own';
export const TOGGLE_TO_REVIEW = 'Ask me before each order';

/**
 * Reason codes (`Run.terminal_reason_code`) that mean one of the person's limits or mandate rules stopped the trade:
 * the policy gates that compare the trade with a limit, and the research worker's POLICY_REJECTED. States (a paused
 * mandate or account, live disabled, expired authority, a stale quote, an order already working) and every research
 * failure (provider outage, schema failure, deadline, no eligible score) are not limits.
 */
export const LIMIT_REASON_CODES: ReadonlySet<string> = new Set([
  'POLICY_REJECTED',
  'STRATEGY_NOT_APPROVED',
  'INSUFFICIENT_CAPITAL',
  'LOSS_LIMIT',
  'MODEL_BUDGET',
  'SPREAD_LIMIT',
  'TRADING_WINDOW',
  'ORDER_TYPE_NOT_ALLOWED',
  'DAILY_LOSS_LATCHED',
  'DRAWDOWN_LIMIT',
  'LOSS_COOLDOWN',
  'MAX_ACTIVE_POSITIONS',
  'MAX_ORDERS_PER_DAY',
  'EXPOSURE_LIMIT',
  'OVERNIGHT_EXPOSURE',
  'SLIPPAGE_LIMIT',
  'PARTICIPATION_LIMIT',
]);

/**
 * Why an abstained run passed, as the sentence after "The crew passed on X." (empty when there is nothing true to say).
 * The mock's sentence names a limit, so it is shown only when the run's reason code is a limit or policy rejection, or
 * when the run carries neither a code nor a text (the mock's own case). Any other code, or an unknown one, shows the
 * run's own words (`Run.reason`, the server's gate or research message): a provider outage is never called a limit,
 * and with no text it adds no sentence at all.
 */
export function abstainReason(reason: string | null | undefined, code?: string | null): string {
  const text = reason?.trim();
  if (code ? LIMIT_REASON_CODES.has(code) : !text) return 'One of your limits was not met.';
  if (!text) return '';
  return /[.!?]$/.test(text) ? text : text + '.';
}

/** `fallback` shows when the book has no run at all (the mock always has one). */
export function AutoPanel({ fallback }: { fallback: ReactNode }) {
  const store = useStore();
  const { runs, mandates, receipts, orders, accountId, liveAccess, refetch } = store;
  // R-H 9: the book is the store's (the one these runs and mandates were read for), not the switch, which can be a
  // frame ahead: a live mandate must never get the paper book's authority button, even for one frame.
  const env = store.mode;
  const liveHealth = useLiveHealth(env === 'live');
  const ui = useUi();
  const runId = selectRunId(runs, ui);
  const run = runs?.find((r) => r.run_id === runId);
  const { room } = useRun(runId, !!runId, 0);
  const d = useMemo(() => (room ? normalize(room) : undefined), [room]);
  // the net of a closed run is on its receipt row: read the receipts once (fresh-gated by the store) when it is missing
  const needReceipt = run?.status === 'Closed' && !receipts?.some((x) => x.run_id === run.run_id);
  useLoad(needReceipt ? ['receipts'] : []);
  if (!run) return <>{fallback}</>;

  const m: Mandate | undefined = mandates?.find((x) => x.mandate_id === run.mandate_id);
  const authority = m?.authority ?? run.mandate_authority;
  const auto = authority === 'auto_paper';
  const researchOnly = authority === 'research_only';
  const fin = isTerminal(run.status);
  const k = d?.rank ?? 0;
  const symbol = d?.symbol ?? run.market_symbol ?? '';
  const shares = d?.position?.held ?? run.shares_held ?? 0;
  const pnl = d?.marketPnl ?? null;
  const ev = d?.events.filter((x) => x.bar <= k).at(-1);
  const net = receipts?.find((x) => x.run_id === run.run_id)?.net_contribution ?? null;
  const qty = d?.proposal?.quantity;

  let head: ReactNode;
  if (run.status === 'Closed') head = net ? `The crew closed ${symbol} at ${smoney(net)} after every cost.` : `The crew closed ${symbol} after every cost.`;
  else if (run.status === 'Abstained') head = `The crew passed on ${symbol}. ${abstainReason(run.reason, run.terminal_reason_code)}`.trimEnd();
  else if (run.status === 'Declined') head = `No trade was placed on ${symbol}.`;
  else if (shares)
    head = (
      <>
        {`The crew holds ${shares} ${symbol} and is managing it. `}
        {pnl != null ? (
          <>
            <span className={isNeg(pnl) ? 'neg' : 'pos'}>{smoney(pnl)}</span>
            {' so far.'}
          </>
        ) : null}
      </>
    );
  else if (run.status === 'Accepted') head = `The crew sent an order for ${qty ? qty + ' ' : ''}${symbol}.`;
  else head = `The crew is researching ${symbol}.`;

  // Every phase the server lists, in its order: the started ones and the planned ones the run still implies. A planned
  // phase has no bars before the proposal (RunSnapshot.phases), so the steps read the snapshot's own list, not the
  // timeline's (which can only place a phase that has bars). A step is done when its phase has ended, current while open.
  const clockBar = room?.clock.bar ?? 0;
  const steps = (room?.phases ?? []).map((p, i) => {
    const started = p.started !== false;
    const ended = started && typeof p.end_bar === 'number' && p.end_bar <= clockBar;
    return (
      <Fragment key={p.name + i}>
        {i ? <i></i> : null}
        <span className={'astep ' + (fin || ended ? 'done' : started ? 'cur' : '')}>{p.name}</span>
      </Fragment>
    );
  });

  const limits: [string, string][] = m
    ? [
        ['Capital', m.capital],
        ['Loss per trade', m.planned_loss],
        ['Gap stress', m.stress_limit],
        ['Loss per day', m.daily_loss],
      ]
    : [];

  const toggle = async () => {
    if (!m) return;
    const ok = await setMandateAuthority(m, auto ? 'review' : 'auto_paper');
    await refetch(['mandates', 'runs', 'summary', 'activity']);
    if (ok) toast(auto ? 'The crew will ask you before each order from the next run.' : 'The crew will trade on its own from the next run.');
  };
  const toggleLabel = auto ? TOGGLE_TO_REVIEW : TOGGLE_TO_AUTO;
  const journal = orders?.items.find((o) => o.run_id === run.run_id);

  return (
    <section className="card clear">
      <div className="actions">
        <span className={'pill ' + (auto ? 'vio' : '')}>
          <Icon k={auto ? 'spark' : 'shield'} />
          {auto ? 'Autonomous · inside your limits' : researchOnly ? 'Research only · no orders are sent' : 'Review mode · asks before each order'}
        </span>
        {fin ? null : (
          <span className="pill mint">
            <span className={'dot ' + (room?.clock.paused ? '' : 'live')}></span>
            {room?.clock.paused ? 'Paused' : 'Trading now'}
          </span>
        )}
      </div>
      <h2>{head}</h2>
      {ev ? (
        <p className="muted" style={{ margin: '0 0 4px', maxWidth: '70ch' }}>
          <b style={{ color: agentColor(ev.role) }}>{actorOf(ev.role, env === 'live')}</b>
          {' '}
          <span className="dim">{'· ' + d!.label(ev.bar) + ' ET ·'}</span>
          {' ' + ev.title + '. ' + ev.detail}
        </p>
      ) : null}
      <div className="asteps">{steps}</div>
      <div className="eyebrow">The limits you set · the crew cannot trade outside them</div>
      <div className="quad quad4" style={{ margin: '8px 0 16px' }}>
        {limits.map(([label, value]) => (
          <div key={label}>
            <small>{label}</small>
            <b>{money(value)}</b>
          </div>
        ))}
      </div>
      <div className="actions">
        {fin ? (
          <>
            <Btn label="Start a new run" action="newRun" style_="primary" onClick={() => startRun(env === 'live', !!liveAccess?.live_ready, liveHealth?.live?.mode === 'exits_only')} />
            {run.status === 'Closed' ? (
              <Btn label="See the receipt" action="receipt" arg={run.display_id} onClick={() => showReceipt(run.run_id, undefined, { displayId: run.display_id, status: 'Closed' })} />
            ) : null}
          </>
        ) : (
          <>
            <Btn label="Watch it live" action="openRun" style_="primary" arg={run.display_id} onClick={() => openRun(run.run_id)} />
            {shares ? (
              <Btn
                label="Flatten position"
                action="flatten"
                style_="danger"
                arg={run.display_id}
                onClick={() => (accountId ? void openFlatten(accountId, journal ?? { run_id: run.run_id }, shares) : toast('Nothing to flatten.'))}
              />
            ) : null}
          </>
        )}
        {m ? (
          <>
            <Btn label="Edit limits" action="mandate" arg={m.mandate_id} onClick={() => openMandateForm(m)} />
            {researchOnly ? null : env === 'live' ? (
              // the live book never changes authority from the Desk: the control is a link to Live access
              <LinkTo label={toggleLabel} route="golive" />
            ) : (
              <Btn label={toggleLabel} action="authToggle" arg={m.mandate_id} onClick={toggle} />
            )}
          </>
        ) : null}
      </div>
    </section>
  );
}
