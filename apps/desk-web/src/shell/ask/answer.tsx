/**
 * Ask the desk: turns an intent and the data it read into an answer (mock `askAnswer` copy and markup).
 *
 * Pure: no reads, no state. Every amount is the server's Decimal string, only formatted (`money`, `smoney`) or
 * prefixed with a sign; nothing is added, compared as a float or rounded. Recorded text (claims, titles, notes) is
 * rendered as React text, never as markup.
 */
import type { ReactNode } from 'react';
import { copy } from '../../copy';
import { ROLE_NAMES } from '../../room/data';
import { names } from '../../routes';
import { money, smoney } from '../../ui/format';
import { AGlyph, Row } from '../../ui/primitives';
import type { AskAction } from './actions';
import type { AskData, GridResolution, PlanPoint } from './data';
import type { Intent } from './router';

export interface AskAnswer {
  role: number;
  body: ReactNode;
  actions: AskAction[];
}

/* ---------- string formatting only ---------- */

const WORDS = ['zero', 'one', 'two', 'three', 'four', 'five', 'six', 'seven', 'eight', 'nine', 'ten'];
const countWord = (n: number): string => WORDS[n] ?? String(n);
/** "18.0" → "18", "6.50" → "6.5" (display of a Decimal string) */
const bp = (score: string): string => score.replace(/(\.\d*?)0+$/, '$1').replace(/\.$/, '');
const isNeg = (d: string): boolean => /^\s*[-−]/.test(d) && !/^\s*[-−+]?0*\.?0*\s*$/.test(d);
const unsigned = (d: string): string => d.trim().replace(/^[-−+]/, '');
/** a loss shown with the minus sign of the mock: "−$24.80" */
const loss = (d: string): string => '−' + money(unsigned(d));
const signedCls = (d: string): string => (isNeg(d) ? 'neg' : 'pos');

/** "0.60" → "60 cents", "0.01" → "1 cent", "1.25" → "$1.25": string formatting of a Decimal, no arithmetic */
export function cents(d: string): string {
  const m = unsigned(d).match(/^0*\.(\d{1,2})0*$/) ?? unsigned(d).match(/^0+$/);
  if (!m) return money(unsigned(d));
  const c = (m[1] ?? '0').padEnd(2, '0').replace(/^0(?=\d)/, '');
  return c === '1' ? '1 cent' : c + ' cents';
}

const sentence = (s: string): string => (/[.!?]$/.test(s.trim()) ? s.trim() : s.trim() + '.');

/* ---------- answers ---------- */

const say = (role: number, body: ReactNode, actions: AskAction[] = []): AskAnswer => ({ role, body, actions });
const p = (text: ReactNode) => <p>{text}</p>;

export const errorAnswer = (text: string): AskAnswer => say(0, p(text));

function planRows(point: PlanPoint, was: PlanPoint, intro: ReactNode): ReactNode {
  return (
    <>
      {intro}
      <Row
        l="Planned loss"
        r={
          <>
            <b className="neg">{loss(point.planned_loss)}</b>
            <small>was {loss(was.planned_loss)}</small>
          </>
        }
      />
      <Row l="Gap scenario" r={<b className="neg">{loss(point.stress_loss)}</b>} />
      <Row l="Reward if both targets fill" r={<b className="pos">+{money(unsigned(point.reward_total))}</b>} />
      {point.issues.length ? (
        point.issues.map((x, i) => (
          <p key={i} style={{ marginTop: 8, color: `var(--${x.blocking ? 'red' : 'amber'}-t)` }}>
            <b>{ROLE_NAMES[x.role] ?? ''}:</b> {x.text}
          </p>
        ))
      ) : (
        <p style={{ marginTop: 8 }}>{copy.ask.noObjection}</p>
      )}
    </>
  );
}

function planEdit(intent: Intent, d: AskData): AskAnswer {
  const r = d.run;
  if (!r) return say(6, p(copy.ask.noRun));
  if (!d.pending || !d.plan) return say(6, p(copy.ask.notPending(r.display_id, r.status)));
  const { options, current, resolution } = d.plan;
  const kind = intent.planKind ?? 'stop';
  if (!options.editable) return say(6, p(options.not_editable_reason ?? copy.ask.notPending(r.display_id, r.status)));
  if (kind === 't2' && options.bounds.target2 === null) return say(6, p(copy.ask.noTarget2));
  if (!resolution) return errorAnswer(copy.common.requestFailed);
  const point = 'exact' in resolution ? resolution.exact : resolution.nearest;
  const level = kind === 'stop' ? point.stop_trigger : point.target2;
  if (level === null) return errorAnswer(copy.common.requestFailed);
  const what = kind === 'stop' ? 'stop' : 'final target';
  const at = <b>{money(level)}</b>;
  let intro: ReactNode;
  if ('exact' in resolution) {
    intro = (
      <p>
        Here is the proposal with the {what} at {at}:
      </p>
    );
  } else {
    // never clamp silently (rulings §1): say why, then show the resolved level labelled as such
    intro = (
      <>
        {whyNot(intent.price ?? '', resolution, kind, d)}
        <p>
          Here is the proposal with the {what} at{' '}
          {resolution.reason === 'off_grid' ? 'the nearest allowed level' : `its ${resolution.bound === 'max' ? 'highest' : 'lowest'} allowed level`}, {at}:
        </p>
      </>
    );
  }
  return say(6, planRows(point, current, intro), [
    { do: 'askApply', runId: r.run_id, kind, price: level },
    { do: 'openRun', runId: r.run_id, displayId: r.display_id, label: 'Open the chart', style: 'sm' },
  ]);
}

function whyNot(price: string, res: Exclude<GridResolution, { exact: PlanPoint }>, kind: 'stop' | 't2', d: AskData): ReactNode {
  const b = d.plan!.options.bounds[kind === 'stop' ? 'stop' : 'target2']!;
  const asked = /^\d+(\.\d+)?$/.test(price) ? money(price) : price;
  return res.reason === 'out_of_bounds' ? (
    <p>
      {asked} is outside the range this plan allows, {money(b.min)} to {money(b.max)}.
    </p>
  ) : (
    <p>
      {asked} is not a step on this plan’s {money(b.step)} grid.
    </p>
  );
}

function skip(intent: Intent, d: AskData): AskAnswer {
  const c = d.candidate;
  if (!c) return help();
  return say(
    4,
    <>
      <p>
        <b>{c.sym}</b> ({c.name}) is {c.state === 'Skipped' ? 'skipped' : `eligible but ranked below ${d.run?.symbol ?? ''}`}.
      </p>
      <p>{c.why}</p>
      <Row l="Score" r={c.score == null ? 'Excluded' : bp(c.score) + ' bp'} />
      <Row l="Net edge" r={c.edge == null ? '—' : money(c.edge)} />
      <Row l="Tail loss" r={c.tail == null ? '—' : money(c.tail)} />
      <Row l="Next look" r={c.valid_until ?? '—'} />
    </>,
    [{ do: 'candidate', sym: intent.sym ?? c.sym }],
  );
}

function news(d: AskData): AskAnswer {
  const ev = d.evidence;
  const actions: AskAction[] = [{ do: 'askEvidence' }];
  if (!ev) return say(1, p(copy.ask.noNews), actions);
  const why = ev.cards.map((c, i) => [c, d.sourceLines?.[i] ?? c.source_label] as const).filter(([c]) => c.section === 'why');
  if (!why.length) return say(1, p(copy.ask.noNews), actions);
  // "seen N times" counts the news items among the why cards (the source-resolution check is listed, not counted)
  const n = why.filter(([c]) => c.type === 'News').length;
  const intro =
    ev.run_source === 'market'
      ? // rulings §5: vendor news is never called an issuer release or confirmed
        `The trade rests on ${countWord(n)} vendor-reported news item${n === 1 ? '' : 's'}:`
      : `The trade rests on ${countWord(ev.independent_events)} issuer release${ev.independent_events === 1 ? '' : 's'}, seen ${n === 1 ? 'once' : countWord(n) + ' times'}:`;
  return say(
    1,
    <>
      {p(intro)}
      {why.map(([c, src]) => (
        <p key={c.ref}>
          • <b>{c.title}</b>
          <br />
          <span className="dim" style={{ fontSize: '12.5px' }}>
            {src} · {c.seen_at_label} ET
          </span>
        </p>
      ))}
      {p(`${ev.cards.length} pieces of evidence are recorded for this run so far.`)}
    </>,
    actions,
  );
}

function worst(d: AskData): AskAnswer {
  const r = d.run;
  const k = d.risk;
  if (r && k?.risk_now) {
    const x = k.risk_now;
    return say(
      7,
      <>
        <p>
          You hold{' '}
          <b>
            {x.held_qty} {r.symbol}
          </b>
          . The stop is at <b>{money(x.protective_stop)}</b>.
        </p>
        <Row l="If the stop fills at its trigger" r={<b className={signedCls(x.loss_at_stop)}>{smoney(x.loss_at_stop)}</b>} />
        <Row l={`If price gaps ${cents(x.gap_offset)} through it`} r={<b className={signedCls(x.loss_at_gap)}>{smoney(x.loss_at_gap)}</b>} />
        <p style={{ marginTop: 8 }}>{copy.ask.worstNote}</p>
      </>,
      [{ do: 'flatten', runId: r.run_id, displayId: r.display_id, label: 'Flatten position' }],
    );
  }
  if (r && d.pending) {
    const pt = k?.point;
    if (!pt || !k?.cash_reservation) return errorAnswer(copy.common.requestFailed);
    return say(
      6,
      <>
        {p(copy.ask.nothingYet)}
        <Row l="Planned loss at the stop" r={<b className="neg">{loss(pt.planned_loss)}</b>} />
        <Row l={`If it gaps to ${money(pt.stress_exit_price)}`} r={<b className="neg">{loss(pt.stress_loss)}</b>} />
        <Row l="Cash reserved" r={<b>{money(k.cash_reservation)}</b>} />
      </>,
      [{ do: 'openRun', runId: r.run_id, displayId: r.display_id, label: 'Open the decision', style: 'primary sm' }],
    );
  }
  if (r && k?.entryWorking) return say(7, p(copy.ask.entryWorking(r.symbol)));
  return say(7, p(copy.ask.nothingAtRisk(d.env)));
}

function needs(d: AskData): AskAnswer {
  const list = d.needs ?? [];
  const n = list.length;
  return say(
    0,
    n ? (
      <>
        <p>
          <b>
            {n} thing{n > 1 ? 's need' : ' needs'} you:
          </b>
        </p>
        {list.map((t, i) => (
          <p key={i}>• {t}</p>
        ))}
      </>
    ) : (
      p(copy.ask.nothingNeeds)
    ),
    [{ do: 'link', route: 'desk', label: 'Open the Desk' }],
  );
}

function cost(d: AskData): AskAnswer {
  const r = d.run;
  const c = d.cost;
  if (!r || !c) return say(8, p(copy.ask.noRun), [{ do: 'link', route: 'models', label: 'Model routing' }]);
  return say(
    8,
    <>
      <p>
        {r.display_id} has used <b>{money(c.settled)}</b> of model spend so far.
        {c.est_cost_per_run === null ? null : ` A full run costs ${money(c.est_cost_per_run)}.`}
      </p>
      {c.roles.map((x) => (
        <Row
          key={x.role}
          l={
            <span className="listrow">
              <AGlyph role={x.role} cls="xs" />
              {ROLE_NAMES[x.role] ?? ''}
            </span>
          }
          r={money(x.cost)}
        />
      ))}
      <p style={{ marginTop: 8 }}>{copy.ask.costNote}</p>
    </>,
    [{ do: 'link', route: 'models', label: 'Model routing' }],
  );
}

function challenger(d: AskData): AskAnswer {
  const list = d.dissents ?? [];
  return say(
    5,
    list.length ? (
      list.map((x, i) => (
        <p key={i}>
          <b>
            {x.on_plan ? 'On Plan ' + x.on_plan : 'On the plan'} ({x.severity.toLowerCase()}):
          </b>{' '}
          {x.answer ? x.claim + ' ' + x.answer : x.claim}
        </p>
      ))
    ) : (
      p(copy.ask.noDissent)
    ),
    [{ do: 'askTeam' }],
  );
}

function strategy(d: AskData): AskAnswer {
  const r = d.run;
  const x = d.extras;
  if (!r || !x?.chosen) return say(4, p(copy.ask.noStrategy));
  const ru = x.runner_up;
  return say(
    4,
    <>
      <p>
        <b>{x.chosen.name}</b> scored {bp(x.chosen.score_bp)} bp.{x.rationale ? ' ' + x.rationale : ''}
      </p>
      {ru ? (
        <p>
          The runner-up, {ru.name}, scored {bp(ru.score_bp)} bp{ru.note ? ': ' + sentence(ru.note) : '.'}
        </p>
      ) : null}
    </>,
    [{ do: 'openRun', runId: r.run_id, displayId: r.display_id, label: 'Open the trade', style: 'sm' }],
  );
}

function pnl(d: AskData): AskAnswer {
  const x = d.pnl;
  if (!x) return errorAnswer(copy.common.requestFailed);
  return say(
    8,
    <>
      <Row l={(d.env === 'live' ? 'Live' : 'Paper') + ' equity'} r={<b>{money(x.equity)}</b>} />
      <Row l="Open position mark" r={x.held_qty ? <b>{x.held_qty} sh</b> : 'Flat'} />
      <Row l="Closed trades" r={<b>{x.closed_trades}</b>} />
      <Row l="Net after all costs" r={<b className={signedCls(x.net)}>{smoney(x.net)}</b>} />
    </>,
    [{ do: 'link', route: 'performance', label: 'Performance' }],
  );
}

function flatten(d: AskData): AskAnswer {
  const r = d.run;
  const n = d.held_qty ?? 0;
  if (!r || !n) return say(7, p(copy.ask.nothingToFlatten));
  return say(7, p(copy.ask.flatten(String(n), r.symbol)), [{ do: 'flatten', runId: r.run_id, displayId: r.display_id, label: 'Review flatten' }]);
}

const help = (): AskAnswer => say(0, p(copy.ask.help));

export function answerFor(intent: Intent, d: AskData): AskAnswer {
  if (d.error) return errorAnswer(d.error);
  switch (intent.kind) {
    case 'planEdit':
      return planEdit(intent, d);
    case 'skip':
      return skip(intent, d);
    case 'news':
      return news(d);
    case 'worst':
      return worst(d);
    case 'needs':
      return needs(d);
    case 'cost':
      return cost(d);
    case 'challenger':
      return challenger(d);
    case 'strategy':
      return strategy(d);
    case 'pnl':
      return pnl(d);
    case 'flatten':
      return flatten(d);
    case 'pause':
      return say(0, p(copy.ask.pause(d.env)), [{ do: 'guardPause' }]);
    case 'refuse':
      return say(
        6,
        p(copy.ask.refuse),
        d.pending && d.run ? [{ do: 'openRun', runId: d.run.run_id, displayId: d.run.display_id, label: 'Open the decision', style: 'primary sm' }] : [],
      );
    case 'screens':
      return say(
        0,
        p(copy.ask.hereYouGo),
        (intent.screens ?? []).map((k) => ({ do: 'link', route: k, label: names[k] })),
      );
    case 'help':
      return help();
  }
}
