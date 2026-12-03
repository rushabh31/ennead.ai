/**
 * The mock's run snapshot carries what the server writes for exit attribution: every sell `fill.booked` shares its
 * `payload.intent_id` with the `exit.triggered` that ordered it, a flatten's sell matches no exit, the entry fills carry
 * the entry intent, and `proposal_extras.chosen.name` names the strategy.
 */
import { describe, expect, test } from 'vitest';
import { createMock, type Mock } from '../../mocks';

type Raw = Record<string, any>;

async function snap(mock: Mock): Promise<Raw> {
  const res = await mock.fetch(`/v1/runs/${mock.seedRunId}/snapshot?environment=paper`);
  return res.json();
}
const exits = (s: Raw) => (s.events as Raw[]).filter((e) => e.type === 'exit.triggered');
const fills = (s: Raw, sell: boolean) =>
  (s.events as Raw[]).filter((e) => e.type === 'fill.booked' && Number(e.display?.qty ?? 0) < 0 === sell);
const ruleOf = (s: Raw, intent: string) => exits(s).find((e) => e.payload.intent_id === intent)?.payload.rule ?? null;

describe('mock exit events', () => {
  test('the seed run: each sell joins its exit, the entry fills carry one entry intent', async () => {
    const mock = createMock({ engine: 'ennead' });
    mock.approveSeed();
    mock.advance(23);
    const s = await snap(mock);
    const sells = fills(s, true);
    expect(sells.length).toBeGreaterThanOrEqual(2);
    expect(sells.map((f) => ruleOf(s, f.payload.intent_id))).toEqual(['scale_out', 'trailing']);
    const buys = fills(s, false);
    expect(buys.length).toBeGreaterThan(0);
    expect(new Set(buys.map((f) => f.payload.intent_id)).size).toBe(1);
    expect(buys[0]!.payload.intent_id).toMatch(/^[0-9a-f-]{36}$/);
    expect(exits(s).map((e) => e.payload.intent_id)).not.toContain(buys[0]!.payload.intent_id);
    expect(s.proposal_extras.chosen.name).toEqual(expect.any(String));
    mock.dispose();
  });

  test('Target 2: the last sell joins the final_target exit', async () => {
    const mock = createMock({ engine: 'ennead', targetFills: true });
    mock.approveSeed();
    mock.advance(23);
    const s = await snap(mock);
    expect(ruleOf(s, fills(s, true).at(-1)!.payload.intent_id)).toBe('final_target');
    mock.dispose();
  });

  test('a flatten after Target 1: its sell has its own intent, matching no exit', async () => {
    const mock = createMock({ engine: 'ennead' });
    mock.approveSeed();
    mock.advance(20);
    mock.world!.flatten(mock.world!.find(mock.seedRunId));
    const s = await snap(mock);
    const sells = fills(s, true);
    expect(ruleOf(s, sells[0]!.payload.intent_id)).toBe('scale_out');
    const last = sells.at(-1)!;
    expect(last.display.title).toBe('Position flattened');
    expect(last.payload.intent_id).toMatch(/^[0-9a-f-]{36}$/);
    expect(ruleOf(s, last.payload.intent_id)).toBeNull();
    mock.dispose();
  });

  test('the same snapshot twice gives the same intents', async () => {
    const mock = createMock({ engine: 'ennead' });
    mock.approveSeed();
    mock.advance(23);
    const ids = (s: Raw) => (s.events as Raw[]).map((e) => e.payload.intent_id ?? null);
    expect(ids(await snap(mock))).toEqual(ids(await snap(mock)));
    mock.dispose();
  });
});
