/**
 * The chart's strategy label and exit attribution, from the data side: `normalize` names the strategy and the bar it was
 * selected at; `tradeAt().sells` gives every sell its cause, joined on `payload.intent_id` from the fill to the
 * `exit.triggered` (or the monitor's `position.reviewed` with rule `agent_exit`) envelope, tape or not.
 */
import { describe, expect, test } from 'vitest';
import { normalize, strategyLabel, tradeAt } from '../../room/data';
import { createMock } from '../../mocks';
import { realSnapshot } from './real';

type Raw = Record<string, any>;
const uuid = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;

async function served(): Promise<Raw> {
  const mock = createMock({ engine: 'ennead' });
  const res = await mock.fetch(`/v1/runs/${mock.seedRunId}/snapshot?environment=paper`);
  const snap = realSnapshot(23, await res.json());
  mock.dispose();
  return snap;
}

async function t2Served(): Promise<Raw> {
  const mock = createMock({ engine: 'ennead', targetFills: true });
  mock.approveSeed();
  mock.advance(23);
  const res = await mock.fetch(`/v1/runs/${mock.seedRunId}/snapshot?environment=paper`);
  const snap = await res.json();
  mock.dispose();
  return snap;
}

const sellFills = (s: Raw) => (s.events as Raw[]).filter((e) => e.type === 'fill.booked' && Number(e.display?.qty ?? 0) < 0);

/** what the server writes: each `exit.triggered` and the next sell fill share an `intent_id` */
function linkIntents(s: Raw): Raw {
  let n = 0;
  let open: string | null = null;
  for (const e of s.events as Raw[]) {
    if (e.type === 'exit.triggered') e.payload = { ...e.payload, intent_id: (open = uuid(90000 + ++n)) };
    else if (e.type === 'fill.booked' && Number(e.display?.qty ?? 0) < 0 && open) {
      e.payload = { ...e.payload, intent_id: open };
      open = null;
    }
  }
  return s;
}

/** a non-tape cause envelope at `bar` for the sell fill `fill`, joined by a fresh `intent_id` */
function addCause(s: Raw, fill: Raw, type: string, rule: string, bar: number, id: number): Raw {
  const intent = uuid(95000 + id);
  fill.payload = { ...fill.payload, intent_id: intent };
  const seq = Math.max(...(s.events as Raw[]).map((e) => e.seq)) + 1;
  s.events.push({
    ...fill,
    seq,
    event_id: uuid(96000 + id),
    type,
    tape: false,
    display: undefined,
    occurred_at: new Date(Date.parse('2026-11-20T15:00:00Z') + bar * 60_000).toISOString(),
    payload: { rule, intent_id: intent, quantity: 15 },
  });
  return s;
}

const causes = (s: Raw, sh = 23) => tradeAt(normalize(s as never), sh).sells.map((m) => m.cause);

describe('the strategy on the chart', () => {
  test('the name is proposal_extras.chosen.name, from the strategy.selected row on', async () => {
    const s = await served();
    s.proposal_extras = { ...s.proposal_extras, chosen: { name: 'Event continuation v5', strategy_version: 'event-continuation@5', score_bp: '9.00' } };
    const d = normalize(s as never);
    expect(d.strategyName).toBe('Event continuation v5');
    const row = d.events.find((e) => e.type === 'strategy.selected')!;
    expect(d.strategyBar).toBe(row.bar);
  });

  test('without chosen, the name comes from the proposal version', async () => {
    const s = await served();
    s.proposal_extras = { ...s.proposal_extras, chosen: undefined };
    const d = normalize(s as never);
    expect(d.strategyName).toBe(strategyLabel(d.proposal!.strategy_version));
    expect(d.strategyName).not.toBe('');
  });

  test('no proposal and no selection: no name, no bar', async () => {
    const s = await served();
    s.proposal_extras = null;
    s.decision = null;
    s.events = s.events.filter((e: Raw) => e.type !== 'strategy.selected');
    s.transcript = s.transcript.filter((r: Raw) => r.title !== 'Strategy selected');
    const d = normalize(s as never);
    expect(d.strategyName).toBeNull();
    expect(d.strategyBar).toBeNull();
  });
});

describe('exit causes', () => {
  test('the KITE fixture: Target 1 is the scale-out, the close is the trailing exit', async () => {
    const d = normalize(linkIntents(await served()) as never);
    const sells = tradeAt(d, 23).sells;
    expect(sells.map((m) => [m.cause, m.closes])).toEqual([
      ['scale_out', false],
      ['trailing', true],
    ]);
    // the request bar is the exit.triggered row's bar
    const trig = d.events.filter((e) => e.type === 'exit.triggered').map((e) => e.bar);
    expect(sells.map((m) => m.requestBar)).toEqual(trig);
    // the closing sell is the same row the chart already calls the exit
    expect(sells[1]!.ev).toBe(tradeAt(d, 23).exit);
  });

  test('the T2 session: the close is the final target', async () => {
    const s = linkIntents(await t2Served());
    expect(causes(s).at(-1)).toBe('final_target');
  });

  test('time_stop and session_close join from non-tape envelopes', async () => {
    for (const rule of ['time_stop', 'session_close', 'stop_breached']) {
      const s = await served();
      addCause(s, sellFills(s).at(-1)!, 'exit.triggered', rule, 20, 1);
      const sells = tradeAt(normalize(s as never), 23).sells;
      expect(sells.at(-1)!.cause).toBe(rule);
      expect(sells.at(-1)!.requestBar).toBe(20);
    }
  });

  test('the Position monitor: a closing and a partial agent exit', async () => {
    const s = await served();
    const [partial, closing] = sellFills(s);
    addCause(s, partial!, 'position.reviewed', 'agent_exit', 18, 1);
    addCause(s, closing!, 'position.reviewed', 'agent_exit', 20, 2);
    const sells = tradeAt(normalize(s as never), 23).sells;
    expect(sells.map((m) => [m.cause, m.closes, m.requestBar])).toEqual([
      ['agent_exit', false, 18],
      ['agent_exit', true, 20],
    ]);
  });

  test('a position.reviewed without rule agent_exit is not a cause', async () => {
    const s = await served();
    addCause(s, sellFills(s).at(-1)!, 'position.reviewed', 'watch', 20, 1);
    expect(causes(s)).toEqual(['scale_out', 'stop']);
  });

  test('no matching envelope: scale_out for a partial, stop for a close, flatten when a flatten is visible', async () => {
    const s = await served();
    expect(causes(s)).toEqual(['scale_out', 'stop']);
    expect(tradeAt(normalize(s as never), 23).sells.map((m) => m.requestBar)).toEqual([null, null]);

    const seq = Math.max(...s.events.map((e: Raw) => e.seq)) + 1;
    const closing = sellFills(s).at(-1)!;
    const bar = closing.display.bar - 1;
    s.events.push({ ...closing, seq, event_id: uuid(97000), type: 'flatten.planned', payload: {}, display: { ...closing.display, bar, kind: 'Flatten', title: 'Flatten planned', qty: 0 } });
    s.transcript.push({ seq, event_id: uuid(97000), bar, role: -2, kind: 'Flatten', title: 'Flatten planned', detail: '', qty: 0, price: '0' });
    s.transcript.sort((a: Raw, b: Raw) => a.bar - b.bar);
    expect(causes(s)).toEqual(['scale_out', 'flatten']);
  });

  test('a partial sell is never drawn as a profit-take unless the server said scale_out', async () => {
    const s = await served();
    s.events = s.events.filter((e: Raw) => !(e.type === 'exit.triggered' && e.payload?.rule === 'scale_out'));
    expect(causes(s)[0]).toBe('stop');
  });

  test('an unknown rule is a stop', async () => {
    const s = await served();
    addCause(s, sellFills(s).at(-1)!, 'exit.triggered', 'corporate_action', 20, 1);
    expect(causes(s).at(-1)).toBe('stop');
  });

  test('sells follow the scrub', async () => {
    const d = normalize(linkIntents(await served()) as never);
    const [first, second] = tradeAt(d, 23).sells.map((m) => m.ev.bar);
    expect(tradeAt(d, first! - 1).sells).toEqual([]);
    expect(tradeAt(d, first!).sells.map((m) => m.cause)).toEqual(['scale_out']);
    expect(tradeAt(d, second!).sells).toHaveLength(2);
  });
});
