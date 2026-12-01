// @vitest-environment jsdom
/** Ask answers: markup and copy against the v8 reference (`askAnswer`), from A-typed fixtures. Pure: no server. */
import { render } from '@testing-library/react';
import { afterAll, beforeAll, beforeEach, describe, expect, test, vi } from 'vitest';
import { answerFor, cents } from '../../shell/ask/answer';
import { AskEntryView, answerQuestion } from '../../shell/ask/AskDialog';
import { loadAskData, topRoleCosts, type AskData, type AskDeps } from '../../shell/ask/data';
import { routeAsk, type Intent } from '../../shell/ask/router';
import { resolveGridPrice } from '../../room/negotiation';
import { setTheme } from '../../theme/theme';
import { ennead, type EnneadPage } from '../ennead-ref';
import { CTX, DISSENT_V1, DISSENT_V2, EXTRAS, RISK_NOW, RUN, VLTA, base, evidence, planOptions, point } from './ask-fixtures';

/** React writes `style="--c: #475467;"` where the mock writes `style="--c:#475467"` */
const hex = (n: string) => Number(n).toString(16).padStart(2, '0').toUpperCase();
/** jsdom also writes `color: #475467` back as `rgb(71, 84, 103)` */
const norm = (html: string) =>
  html.replace(/style="([^"]*)"/g, (_, s: string) =>
    `style="${s
      .replace(/rgb\((\d+), (\d+), (\d+)\)/g, (_m, r: string, g: string, b: string) => '#' + hex(r) + hex(g) + hex(b))
      .replace(/:\s+/g, ':')
      .replace(/;\s*/g, ';')
      .replace(/;$/, '')}"`,
  );

function html(intent: Intent, d: AskData): string {
  const { container } = render(<AskEntryView e={{ id: 1, a: answerFor(intent, d) }} run={() => {}} />);
  return norm(container.querySelector('.aska')!.outerHTML);
}
const text = (intent: Intent, d: AskData) => {
  const { container } = render(<AskEntryView e={{ id: 1, a: answerFor(intent, d) }} run={() => {}} />);
  return container.querySelector('.aska .body')!.textContent ?? '';
};

let ref: EnneadPage;
const refAnswers = new Map<string, string>();
async function refAsk(q: string): Promise<string> {
  if (refAnswers.has(q)) return refAnswers.get(q)!;
  const w = ref.dom.window as unknown as { Event: typeof Event };
  ref.document.querySelector<HTMLInputElement>('#askInput')!.value = q;
  ref.document.querySelector('#askForm')!.dispatchEvent(new w.Event('submit', { bubbles: true, cancelable: true }));
  await new Promise((r) => setTimeout(r, 0));
  const out = norm([...ref.document.querySelectorAll('#askThread .aska')].at(-1)!.outerHTML);
  refAnswers.set(q, out);
  return out;
}

beforeAll(async () => {
  ref = await ennead({ route: 'desk' });
  await ref.act('search');
});
afterAll(() => ref.close());
beforeEach(() => setTheme('light'));

const ask = (q: string) => routeAsk(q, CTX);

describe('answers equal the v8 reference', () => {
  test('needs: one item', async () => {
    expect(html(ask('What needs me?'), base({ needs: ['Approve or decline a paper order'] }))).toBe(await refAsk('What needs me?'));
  });

  test('news: fixture run, one issuer release seen three times, 15 cards', async () => {
    const { evidence: ev, sourceLines } = evidence();
    expect(html(ask('Show me the news behind this'), base({ evidence: ev, sourceLines }))).toBe(await refAsk('Show me the news behind this'));
  });

  test('worst: pending, the crew point', async () => {
    const d = base({ risk: { risk_now: null, point: planOptions().crew, cash_reservation: '2003.00', entryWorking: false } });
    expect(html(ask('What is my worst case right now?'), d)).toBe(await refAsk('What is my worst case right now?'));
  });

  test('skip VLTA', async () => {
    expect(html(ask('Why did you skip VLTA?'), base({ candidate: VLTA }))).toBe(await refAsk('Why did you skip VLTA?'));
  });

  test('strategy with the runner-up note', async () => {
    expect(html(ask('Why this strategy?'), base({ extras: EXTRAS }))).toBe(await refAsk('Why this strategy?'));
  });

  test('challenger: v1 only', async () => {
    expect(html(ask('What did the Challenger say?'), base({ dissents: [DISSENT_V1] }))).toBe(await refAsk('What did the Challenger say?'));
  });

  test('cost: settled spend, the top three roles, the routing estimate', async () => {
    const d = base({ cost: { settled: '0.67', roles: [{ role: 5, cost: '0.15' }, { role: 3, cost: '0.14' }, { role: 1, cost: '0.13' }], est_cost_per_run: '0.84' } });
    expect(html(ask('How much have the models cost?'), d)).toBe(await refAsk('How much have the models cost?'));
  });

  test('planEdit on the grid with no issue (stop 49.60, as the mock grid has it)', async () => {
    const options = planOptions();
    const res = resolveGridPrice(options, 'stop', '49.60');
    const d = base({ plan: { options, current: options.crew, resolution: res } });
    expect(html(ask('Move the stop to 49.60'), d)).toBe(await refAsk('Move the stop to 49.60'));
  });

  test.each(['pause', 'approve it', 'perf', 'li'])('%s', async (q) => {
    expect(html(ask(q), base({ held_qty: 0 }))).toBe(await refAsk(q));
  });

  test('pnl and flatten with nothing held', async () => {
    const d = base({ pending: true, pnl: { equity: '25884.60', closed_trades: 0, net: '0.00', held_qty: 0 }, held_qty: 0 });
    expect(html(ask('how am i doing'), d)).toBe(await refAsk('how am i doing'));
    expect(html(ask('flatten'), d)).toBe(await refAsk('flatten'));
  });
});

describe('states the reference does not reach', () => {
  test('worst: held (mock copy restored from gap_offset)', () => {
    const t = text(ask('worst case'), base({ pending: false, risk: { risk_now: RISK_NOW, point: null, cash_reservation: null, entryWorking: false } }));
    expect(t).toBe(
      'You hold 40 KITE. The stop is at $49.50.If the stop fills at its trigger−$21.20If price gaps 60 cents through it−$45.20A stop can fill below its trigger, so the second line is the honest worst case in this model.Flatten position',
    );
  });

  test('worst: pending with a draft point', () => {
    const t = text(ask('worst case'), base({ risk: { risk_now: null, point: point(4960, 5110), cash_reservation: '2003.00', entryWorking: false } }));
    expect(t).toContain('Planned loss at the stop−$20.80');
    expect(t).toContain('If it gaps to $49.00−$42.60');
  });

  // deviation shell-ask-entry-working
  test('worst: entry working, nothing filled', () => {
    expect(text(ask('risk'), base({ pending: false, risk: { risk_now: null, point: null, cash_reservation: null, entryWorking: true } }))).toBe(
      'Nothing is at risk yet. KITE is in play, the entry order is working.',
    );
  });

  test('worst: flat', () => {
    expect(text(ask('risk'), base({ env: 'live', pending: false, risk: { risk_now: null, point: null, cash_reservation: null, entryWorking: false } }))).toBe(
      'Nothing is at risk. No shares are held and no order is working in the live book.',
    );
  });

  test('challenger: v1 then v2', () => {
    expect(text(ask('dissent'), base({ dissents: [DISSENT_V1, DISSENT_V2] }))).toBe(
      'On Plan v1 (medium): ' + DISSENT_V1.claim + ' ' + DISSENT_V1.answer + 'On Plan v2 (low): ' + DISSENT_V2.claim + ' ' + DISSENT_V2.answer + 'See it on the team map',
    );
  });

  test('strategy without a runner-up', () => {
    expect(text(ask('why this strategy'), base({ extras: { ...EXTRAS, runner_up: null } }))).toBe(
      'Event continuation v3 scored 18 bp. ' + EXTRAS.rationale + 'Open the trade',
    );
  });

  test('needs: zero and two', () => {
    expect(text(ask('queue'), base({ needs: [] }))).toBe('Nothing needs you right now.Open the Desk');
    expect(text(ask('queue'), base({ needs: ['A', 'B'] }))).toBe('2 things need you:• A• BOpen the Desk');
  });

  test('cost without a routing estimate never prints $0.00', () => {
    const t = text(ask('cost'), base({ cost: { settled: '0.67', roles: [], est_cost_per_run: null } }));
    expect(t).toContain('R-1042 has used $0.67 of model spend so far.');
    expect(t).not.toContain('A full run costs');
  });

  // deviation shell-ask-read-failed
  test('a failed read: the common error text, no actions', () => {
    const { container } = render(<AskEntryView e={{ id: 1, a: answerFor(ask('news'), base({ error: 'The request failed.' })) }} run={() => {}} />);
    expect(container.querySelector('.who')!.textContent).toBe('Coordinator');
    expect(container.querySelector('.body')!.innerHTML).toBe('<p>The request failed.</p>');
  });

  // deviation shell-ask-empty-states
  test('no dissent, no chosen strategy, no run yet: said, not invented', () => {
    expect(text(ask('dissent'), base({ dissents: [] }))).toBe('The Challenger has raised no objection on this run yet.See it on the team map');
    expect(text(ask('why this strategy'), base({ extras: null }))).toBe('The crew has not chosen a strategy for this run yet.');
    expect(text(ask('cost'), base({ run: null }))).toBe('There is no run in this book yet.Model routing');
  });

  test('news with no why cards', () => {
    const ev = { ...evidence().evidence, cards: [] };
    expect(text(ask('news'), base({ evidence: ev }))).toBe('No news has been recorded for this run yet.Open the full evidence');
  });

  test('cents is string formatting only', () => {
    expect(cents('0.60')).toBe('60 cents');
    expect(cents('0.6')).toBe('60 cents');
    expect(cents('0.05')).toBe('5 cents');
    expect(cents('0.01')).toBe('1 cent');
    expect(cents('1.25')).toBe('$1.25');
  });
});

// deviation shell-ask-plan-bound (rulings §1: never clamp silently)
describe('planEdit (rulings §1: never clamp silently)', () => {
  const editAt = (q: string, options = planOptions()) => {
    const intent = ask(q);
    const res = resolveGridPrice(options, intent.planKind!, intent.price!);
    return text(intent, base({ plan: { options, current: options.crew, resolution: res } }));
  };

  // deviation shell-ask-noise-threshold: A's grid flags 49.60 (threshold 49.54) where the mock grid does not
  test('on the grid with an issue', () => {
    const issue = { code: 'STOP_INSIDE_RECENT_RANGE', role: 2, blocking: false, gate: null, text: 'A stop at $49.60 sits inside the range of the last ten candles.' } as const;
    const options = planOptions();
    const p = options.points.find((x) => x.stop_trigger === '49.60' && x.target2 === '51.10')!;
    p.issues = [issue];
    const t = editAt('Move the stop to 49.60', options);
    expect(t).toContain('Technical analyst: A stop at $49.60 sits inside the range of the last ten candles.');
    expect(t).not.toContain('No agent objects');
    const { container } = render(<AskEntryView e={{ id: 1, a: answerFor(ask('Move the stop to 49.60'), base({ plan: { options, current: options.crew, resolution: resolveGridPrice(options, 'stop', '49.60') } })) }} run={() => {}} />);
    expect(container.querySelector('.body p[style]')!.getAttribute('style')).toBe('margin-top: 8px; color: var(--amber-t);');
  });

  test('out of bounds, low: the range sentence, then the lowest level labelled', () => {
    const t = editAt('move the stop to 48.00');
    expect(t).toContain('$48.00 is outside the range this plan allows, $49.35 to $49.95.');
    expect(t).toContain('Here is the proposal with the stop at its lowest allowed level, $49.35:');
  });

  test('out of bounds, high', () => {
    const t = editAt('raise the stop to 50.40');
    expect(t).toContain('$50.40 is outside the range this plan allows, $49.35 to $49.95.');
    expect(t).toContain('at its highest allowed level, $49.95:');
  });

  test('off the grid: the step sentence, then the nearest level', () => {
    const t = editAt('move the stop to 49.62');
    expect(t).toContain('$49.62 is not a step on this plan’s $0.05 grid.');
    expect(t).toContain('Here is the proposal with the stop at the nearest allowed level, $49.60:');
  });

  test('Ask passes the raw string to the resolver and never computes a price', async () => {
    const options = planOptions();
    const resolve = vi.fn(() => ({ nearest: options.points[0]!, reason: 'out_of_bounds' as const, bound: 'min' as const }));
    const deps = {
      env: 'paper',
      accountId: 'acc',
      run: RUN,
      snapshot: async () => ({ decision: { status: 'pending_approval', decision_id: 'dec-1042', review: { cash_reservation: '2003.00' } }, clock: { bar: 10 } }),
      planOptions: async () => options,
      draft: () => null,
      resolveGridPrice: resolve,
    } as unknown as AskDeps;
    const d = await loadAskData(ask('move the stop to 12.3'), deps);
    expect(resolve).toHaveBeenCalledWith(options, 'stop', '12.3');
    expect(text(ask('move the stop to 12.3'), d)).toContain('$12.30 is outside the range');
    const a = answerFor(ask('move the stop to 12.3'), d);
    expect(a.actions[0]).toEqual({ do: 'askApply', runId: RUN.run_id, kind: 'stop', price: '49.35' });
  });

  test('not editable: the server reason', () => {
    const options = planOptions({ editable: false, not_editable_reason: 'The proposal expired on the run clock.' });
    expect(editAt('move the stop to 49.60', options)).toBe('The proposal expired on the run clock.');
  });

  test('no decision waiting', () => {
    expect(text(ask('move the stop to 49.60'), base({ pending: false, run: { ...RUN, status: 'Open' } }))).toBe(
      'The plan can only be changed by you while a proposal is waiting. R-1042 is open.',
    );
  });

  test('Target 2 on the grid', () => {
    const t = editAt('move the target to 51.20');
    expect(t).toContain('Here is the proposal with the final target at $51.20:');
    expect(t).toContain('Reward if both targets fill+$36.05');
  });

  // deviation shell-ask-t2-advisory-text: the server's TARGET2_* texts, rendered as is under the Quant researcher
  test('Target 2 with a server advisory', () => {
    const options = planOptions();
    const p = options.points.find((x) => x.stop_trigger === '49.50' && x.target2 === '50.90')!;
    p.issues = [{ code: 'TARGET2_BELOW_MODEL', role: 3, blocking: false, gate: null, text: 'A final target of $50.90 gives up $4.00 of modelled reward.' }];
    expect(editAt('move the target to 50.90', options)).toContain('Quant researcher: A final target of $50.90 gives up $4.00 of modelled reward.');
  });

  test('Target 2 when the plan has none', () => {
    const options = planOptions({}, false);
    expect(text(ask('move the target to 51.20'), base({ plan: { options, current: options.crew, resolution: null } }))).toBe('This plan has no second target.');
  });

  test('apply carries the resolved grid string; the button keeps the mock data-arg', () => {
    const options = planOptions();
    const a = answerFor(ask('Move the stop to 49.6'), base({ plan: { options, current: options.crew, resolution: resolveGridPrice(options, 'stop', '49.6') } }));
    expect(a.actions[0]).toEqual({ do: 'askApply', runId: RUN.run_id, kind: 'stop', price: '49.60' });
    const { container } = render(<AskEntryView e={{ id: 1, a }} run={() => {}} />);
    expect(container.querySelector('[data-do=askApply]')!.getAttribute('data-arg')).toBe('stop|49.6');
  });
});

test('topRoleCosts: Decimal compare, ties to the lower role, nulls skipped', () => {
  const s = (index: number, cost: string | null) => ({ index, cost }) as never;
  expect(topRoleCosts([s(0, '0.05'), s(1, '0.13'), s(3, '0.14'), s(5, '0.15'), s(6, null), s(7, '0.13')])).toEqual([
    { role: 5, cost: '0.15' },
    { role: 3, cost: '0.14' },
    { role: 1, cost: '0.13' },
  ]);
});

describe('loading through deps', () => {
  const deps = (over: Partial<AskDeps> = {}) =>
    ({
      env: 'paper',
      accountId: 'acc',
      run: { ...RUN, symbol: '' },
      snapshot: async () => ({
        run: { status: 'Open', shares_held: 40 },
        instrument: { symbol: 'KITE' },
        decision: null,
        position: { held_qty: 40 },
        risk_now: RISK_NOW,
        clock: { bar: 15 },
        proposal_extras: EXTRAS,
      }),
      candidates: async () => CTX.candidates,
      ...over,
    }) as unknown as AskDeps;

  test('a fixture run: the symbol comes from the snapshot read, not a re-rendered ref', async () => {
    const a = await answerQuestion('why kite', deps());
    expect(a.role).toBe(4);
    const w = await answerQuestion('worst case', deps());
    const { container } = render(<AskEntryView e={{ id: 1, a: w }} run={() => {}} />);
    expect(container.querySelector('.body p')!.textContent).toBe('You hold 40 KITE. The stop is at $49.50.');
  });

  test('shares held but no risk_now: the error text, never "no shares are held"', async () => {
    const base = deps();
    const snap = await base.snapshot('x');
    const d = await loadAskData(ask('worst case'), { ...base, snapshot: async () => ({ ...snap, risk_now: null }) } as AskDeps);
    expect(text(ask('worst case'), d)).toBe('The request failed.');
  });
});

describe('rate limits (a 429 never strands an answer)', () => {
  test('the first read answers 429, the retry after Retry-After resolves the answer; nothing is written', async () => {
    const limited = Object.assign(new Error('The desk is receiving too many requests.'), { status: 429, retryAfterMs: 5 });
    let calls = 0;
    const deps = {
      env: 'paper',
      accountId: 'acc',
      run: RUN,
      snapshot: async () => {
        calls++;
        if (calls === 1) throw limited;
        return { run: { status: 'Review ready' }, instrument: { symbol: 'KITE' }, decision: null, clock: { bar: 10 }, proposal_extras: EXTRAS };
      },
      candidates: async () => CTX.candidates,
    } as unknown as AskDeps;
    const a = await answerQuestion('why this strategy', deps);
    expect(calls).toBe(2);
    const { container } = render(<AskEntryView e={{ id: 1, a }} run={() => {}} />);
    expect(container.textContent).toContain('Event continuation v3 scored 18 bp.');
  });

  test('a read that keeps answering 429 ends in the error text after the retries, never a crash', async () => {
    const limited = Object.assign(new Error('The desk is receiving too many requests.'), { status: 429, retryAfterMs: 1 });
    let calls = 0;
    const d = await loadAskData(ask('why this strategy'), {
      env: 'paper',
      accountId: 'acc',
      run: RUN,
      snapshot: async () => {
        calls++;
        throw limited;
      },
    } as unknown as AskDeps);
    expect(calls).toBe(3);
    expect(d.error).toBe('The desk is receiving too many requests.');
  });

  test('a non-429 failure is not retried', async () => {
    let calls = 0;
    await loadAskData(ask('why this strategy'), {
      env: 'paper',
      run: RUN,
      snapshot: async () => {
        calls++;
        throw Object.assign(new Error('boom'), { status: 500 });
      },
    } as unknown as AskDeps);
    expect(calls).toBe(1);
  });
});
