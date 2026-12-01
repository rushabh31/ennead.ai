// @vitest-environment jsdom
/**
 * The Room and the desk on data shaped exactly as the real server sends it for the earnings fixture
 * (contracts/test-vectors/room.json at bars 10, 12, 20 and 23, the real tape and its real event types): one dissent, no
 * Target 2, no plan-revision event, a time stop at bar 23, planned phases with bars, `plan_by_bar`, `proposal_extras`.
 * The mock's own story (Target 2, two dissents, time limit 10:30) is not in play here.
 */
import { fireEvent } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import room from '../../../../../contracts/test-vectors/room.json';
import { normalize, planAt, tradeAt, latestDissent } from '../../room/data';
import { createMock } from '../../mocks';
import { $, click, renderRoom, tick } from './helpers';
import { realSnapshot, REAL_BARS, TAPE_TYPES, type RealBar } from './real';

const text = (selector: string) => [...document.querySelectorAll(selector)].map((e) => e.textContent ?? '');
/** the real server's earnings run is @3: no final target, so its plan grid has one point per stop (`bounds.target2` null) */
const withoutTarget2 = (g: any): any => {
  const keep = (p: any) => ({ ...p, target2: null, reward_target2: null, reward_rest: null, rest_kind: 'none', reward_total: p.reward_target1 });
  const t2 = g.crew.target2;
  return { ...g, bounds: { ...g.bounds, target2: null }, crew: keep(g.crew), points: g.points.filter((p: any) => p.target2 === t2).map(keep) };
};
const open = async (bar: RealBar) =>
  renderRoom({
    prepare: (m) => {
      m.override('getRunSnapshot', (s: any) => realSnapshot(bar, s));
      m.override('getPlanOptions', withoutTarget2);
    },
  });
/** the transcript, oldest first, as "title" */
const titles = () => text('#feedList .fi .what b').map((t) => t.replace(/\.$/, '')).reverse();
const phases = () => [...document.querySelectorAll<HTMLButtonElement>('button.phase')].map((b) => [b.textContent, b.disabled ? 'planned' : 'started']);
const rungs = () => text('.ladder .rung');

async function served(bar: RealBar) {
  const mock = createMock({ engine: 'ennead' });
  const res = await mock.fetch(`/v1/runs/${mock.seedRunId}/snapshot?environment=paper`);
  const snap = realSnapshot(bar, await res.json());
  mock.dispose();
  return snap;
}

describe('real shapes: the adapter', () => {
  test('the fixture is the server vector: the quote, position and series agree at every bar', async () => {
    for (const bar of REAL_BARS) {
      const v = (room.snapshots as any[]).find((s) => s.bar === bar)!;
      const s = await served(bar);
      expect(s.quote).toEqual(v.quote);
      expect(s.quote_by_bar[bar]).toEqual(v.quote);
      expect(s.pnl_by_bar[bar]).toBe(v.market_pnl);
      expect(s.plan_by_bar).toHaveLength(24);
    }
  });

  test('every tape row has a type the server sends, none of the mock-era names', async () => {
    const s = await served(23);
    const types = new Set(s.events.map((e: any) => e.type));
    for (const gone of ['plan.proposed', 'plan.revised', 'challenge.raised', 'fill.recorded', 'gate.blocked', 'order.submitted']) expect(types.has(gone)).toBe(false);
    expect(Object.values(TAPE_TYPES)).toContain('stress.tested');
    expect(types).toEqual(new Set([...Object.values(TAPE_TYPES), 'approval.requested', 'approval.granted']));
  });

  test('bar 10: awaiting your call', async () => {
    const d = normalize((await served(10)) as never);
    const t = tradeAt(d, 10);
    expect(d.pending).toBe(true);
    expect(t).toMatchObject({ planned: true, declined: false, submitted: false, flatten: false, v2Bar: null, held: 0 });
    expect(d.dissents).toHaveLength(1);
    expect(latestDissent(d.dissents, 10)?.summary).toContain('stressed exit at $48.90');
    expect(d.proposal?.rationale).toBe('A confirmed issuer release and executable spread cleared the strategy gates.');
    expect(d.proposal?.runner_up?.note).toBe('Volume confirmed the breakout. A smaller conservative payoff places it second.');
    expect(d.phases.map((p) => [p.name, p.started, p.start, p.end])).toEqual([
      ['Research', true, 0, 8],
      ['Decide', true, 8, 11],
      ['Enter', false, 11, 14],
      ['Manage', false, 14, 23],
      ['Exit', false, 23, 24],
    ]);
    expect(planAt(d, 9)).toBe(d.plan); // before the proposal the server's per-bar plan is null: the final plan stands in, guarded by `planned`
    expect(d.lanes.map((l) => [l.role, l.name, l.full])).toEqual(
      expect.arrayContaining([[1, 'News', 'News analyst'], [-1, 'Gateway', 'Paper gateway'], [-2, 'You', 'You']]),
    );
  });

  test('bar 12: the plan at the bar, not the plan at the end', async () => {
    const d = normalize((await served(12)) as never);
    expect(planAt(d, 12)!.levels.map((l) => [l.kind, l.price, l.pnl])).toEqual([
      ['target1', '50.75', '18.75'],
      ['entry', '50.00', null],
      ['stop', '49.50', '-24.80'],
    ]);
    expect(tradeAt(d, 12)).toMatchObject({ held: 16, buyQty: 16, full: false, submitted: true });
  });

  test('bars 20 and 23: plan v2 comes from the plan, the scale-out from the tape, the exit from the shares left', async () => {
    const d = normalize((await served(23)) as never);
    expect(planAt(d, 12)!.revision).toBe(1);
    expect(planAt(d, 20)!.revision).toBe(2);
    expect(d.plan!.timeLimitBar).toBe(23);
    const at20 = tradeAt(d, 20);
    expect(at20).toMatchObject({ v2Bar: 19, held: 15 });
    expect(at20.t1?.title).toBe('Target 1 filled');
    expect(at20.exit).toBeUndefined();
    expect(tradeAt(d, 23).exit?.title).toBe('Position closed');
    // the hover group of each row follows from its type, the payload rule and the shares left
    const ov = Object.fromEntries(d.events.map((e) => [e.title, e.ov]));
    expect(ov).toMatchObject({
      'Gap risk challenged': 'plan',
      'Plan v1 proposed': 'plan',
      'Approval requested': 'q',
      'Approved the paper order': 'q',
      'Entry submitted': 'entry',
      'Entry partially filled': 'entry',
      'Target 1 reached': 't1',
      'Target 1 filled': 't1',
      'Stop triggered': 'exit',
      'Position closed': 'exit',
      'Receipt reconciled': null,
      'Position under watch': null,
    });
  });
});

describe('real shapes: the Room', () => {
  test('bar 10: transcript, phases, ladder without Target 2, the call card', async () => {
    await open(10);
    expect(titles()).toEqual(['Snapshot pinned', 'Release verified', 'Spread checked', 'Downside estimated', 'Strategy selected', 'Gap risk challenged', 'Plan v1 proposed', 'Approval requested']);
    // the kinds of the new vocabulary come from the transcript, not from the stored displays (which say Decision / Observe)
    expect(text('#feedList .fi > :last-child').slice(0, 3)).toEqual(['Asked', 'Plan', 'Dissent']);
    expect(phases()).toEqual([['Research', 'started'], ['Decide', 'started'], ['Enter', 'planned'], ['Manage', 'planned'], ['Exit', 'planned']]);
    expect(rungs()).toEqual(['Target 1 · sell 2550.75 · +$18.00', 'Entry · up to 40≤ 50.05', 'Stop · sell all49.50 · −$24.80']);
    expect(text('.mk')).toContain('Plan v1 · 10:10');
    expect(text('.vlabel')).toEqual(['Time limit 10:23']);
    expect($('.callcard').textContent).toContain('Buy 40 KITE at up to $50.05?');
    // v8 vote line: support, object (dissent plus issue overlay), standby; the standing objection is an issue row
    expect($('.callcard .votes + .dim').textContent).toBe('6 support · 1 object · 2 on standby');
    expect($('.callcard .issues').textContent).toContain('Challenger: A stressed exit at $48.90 yields a modeled $46.60 loss within the $55 stress ceiling.');
    // the strategy card reads the root's proposal_extras
    expect(document.body.textContent).toContain('A confirmed issuer release and executable spread cleared the strategy gates.');
    expect(document.body.textContent).toContain('Volume confirmed the breakout. A smaller conservative payoff places it second.');
    expect(text('.lname').some((t) => t.startsWith('News'))).toBe(true);
    // no final target: the risk-reward row names T1 only (the draghint copy keeps the mock's wording)
    expect($('.callcard .rr + .row').textContent).not.toContain('T2');
  });

  test('bar 12: entry submitted and partly filled', async () => {
    await open(12);
    expect(titles().slice(-3)).toEqual(['Approved the paper order', 'Entry submitted', 'Entry partially filled']);
    expect(phases()).toEqual([['Research', 'started'], ['Decide', 'started'], ['Enter', 'started'], ['Manage', 'planned'], ['Exit', 'planned']]);
    expect(rungs()).toEqual(['Target 1 · sell 2550.75 · +$18.75', 'Entry · up to 40≤ 50.05', 'Stop · sell all49.50 · −$24.80']);
    expect(text('.mk')).toEqual(expect.arrayContaining(['Plan v1 · 10:10', 'You approved', 'Bought 16 of 40 @ 50.00']));
    expect(document.body.textContent).toContain('Position needs attention');
    expect(document.body.textContent).toContain('16 shares held · 0 confirmed protected');
  });

  test('bar 20: plan v2 on the ladder and the chart, the scale-out on the transcript', async () => {
    await open(20);
    expect(titles().slice(-3)).toEqual(['Position under watch', 'Target 1 reached', 'Target 1 filled']);
    expect(phases()).toEqual([['Research', 'started'], ['Decide', 'started'], ['Enter', 'started'], ['Manage', 'started'], ['Exit', 'planned']]);
    expect(rungs()).toEqual(['Target 1 · sell 25 ✓50.75 · +$18.00', 'Stop · raised50.60 · +$8.55', 'Entry · 40 filledavg 50.03', 'Old stop49.50']);
    expect(text('.mk')).toEqual(expect.arrayContaining(['Plan v2 · stop raised to 50.60', 'Target 1 · sold 25 @ 50.80', 'Bought 40 · avg 50.03']));
    expect(document.body.textContent).toContain('Revised 10:19 · Plan v2: the scale-out armed the trailing exit.');
    expect(document.body.textContent).toContain('A one-minute close is at or below $50.60');
    expect(text('#feedList .fi').map((t) => t.includes('Target 1 reached'))).toContain(true);
    expect([...document.querySelectorAll('#feedList .fi')].filter((e) => e.getAttribute('data-hov') === 't1')).toHaveLength(2);
  });

  test('bar 23: closed, the exit marker, the plan complete, and scrubbing back shows the plan as it was', async () => {
    await open(23);
    expect(titles().slice(-3)).toEqual(['Stop triggered', 'Position closed', 'Receipt reconciled']);
    expect(phases().every(([, s]) => s === 'started')).toBe(true);
    expect(text('.mk').some((t) => t.startsWith('Exit ·'))).toBe(true);
    expect(text('.vlabel')).toEqual(['Time limit 10:23']);
    expect(document.body.textContent).toContain('Plan complete');
    expect([...document.querySelectorAll('#feedList .fi')].filter((e) => e.getAttribute('data-hov') === 'exit')).toHaveLength(2);
    // back to bar 12: Plan v1 as the server projected it then (entry 50.00, target +18.75, no raised stop)
    fireEvent.change($('#scrub'), { target: { value: '12' } });
    await tick(20);
    expect(rungs()).toEqual(['Target 1 · sell 2550.75 · +$18.75', 'Entry · up to 40≤ 50.05', 'Stop · sell all49.50 · −$24.80']);
    expect(document.body.textContent).not.toContain('Revised 10:19');
    expect(document.body.textContent).toContain('The price trades at or below the $49.50 stop');
    expect(document.body.textContent).not.toContain('A one-minute close is at or below $50.60');
    await click($('#tfollow'));
  });
});

describe('real shapes: a declined run', () => {
  /** the server keeps the plan of a declined run (the proposal existed) and projects one decline event into two rows */
  test('the plan is there, one event makes both rows, and the Room says the plan was not used', async () => {
    const { mock } = await renderRoom({ prepare: (m) => m.finishRun('Declined') });
    const res = await mock.fetch(`/v1/runs/${mock.seedRunId}/snapshot?environment=paper`);
    const snap = (await res.json()) as any;
    expect(snap.plan).not.toBeNull();
    expect(snap.plan_by_bar[10]).not.toBeNull();
    expect(snap.plan_by_bar[11]).toBeNull();
    expect(snap.events.filter((e: any) => e.type === 'approval.declined')).toHaveLength(1);
    const declined = snap.transcript.filter((r: any) => r.seq === snap.events.find((e: any) => e.type === 'approval.declined').seq);
    // the person's row is titled "Declined the proposal" (server) or "You declined" (the v8 mock world's copy)
    expect(declined.map((r: any) => r.role)).toEqual([-2, -1]);
    expect(['Declined the proposal', 'You declined']).toContain(declined[0].title);
    expect(declined[1].title).toBe('Proposal declined');
    const you = declined[0].title + '.';
    expect(snap.phases.map((p: any) => [p.name, p.started])).toEqual([['Research', true], ['Decide', true]]);

    expect(text('#feedList .fi .what b').slice(0, 2)).toEqual(['Proposal declined.', you]);
    // two rows of one event keep distinct ids (no duplicate keys, each opens on its own)
    const ids = [...document.querySelectorAll('#feedList .fi')].map((e) => e.getAttribute('data-eid'));
    expect(new Set(ids).size).toBe(ids.length);
    expect(document.body.textContent).toContain('Plan v1 was not used. You declined the proposal.');
    expect(document.body.textContent).toContain('You declined at 10:10 ET. No order was sent.');
    expect(text('.mk')).not.toContain('Plan v1 · 10:10');
  });
});

describe('real shapes: before a proposal', () => {
  const start = async (m: ReturnType<typeof createMock>, fixture: string) => {
    const res = await m.fetch('/v1/mandates/00000000-0000-4000-8000-000000000010/runs', {
      method: 'POST',
      headers: { 'content-type': 'application/json', 'idempotency-key': 'k' },
      body: JSON.stringify({ fixture }),
    });
    return (await res.json()) as { run_id: string };
  };

  test('an abstained run: run.abstained, no plan, the planned phases are gone, the gate is on the chart and the card', async () => {
    const { mock } = await renderRoom({ prepare: async (m) => void (await start(m, 'wide-spread-session')) });
    const run = (await (await mock.fetch('/v1/accounts/00000000-0000-4000-8000-000000000002/runs')).json()).items[0];
    const snap = (await (await mock.fetch(`/v1/runs/${run.run_id}/snapshot?environment=paper`)).json()) as any;
    expect(snap.events.map((e: any) => e.type)).toContain('run.abstained');
    expect(snap.plan).toBeNull();
    expect(snap.plan_by_bar.every((p: unknown) => p === null)).toBe(true);
    expect(snap.phases.map((p: any) => [p.name, p.started])).toEqual([['Research', true], ['Blocked', true]]);
    expect(text('#feedList .fi .what b')[0]).toBe('Entry blocked.');
    expect(document.body.textContent).toContain('The Portfolio planner writes the plan once a strategy is chosen.');
    expect(document.body.textContent).toContain('No strategy chosen. Entry was blocked at 10:06');
    expect(phases().map(([n]) => n)).toEqual(['Research', 'Blocked']);
  });

  test('research under way: the phases ahead have no bars yet and are not drawn', async () => {
    const { mock } = await renderRoom({ prepare: async (m) => void (await start(m, 'earnings-session')) });
    const run = (await (await mock.fetch('/v1/accounts/00000000-0000-4000-8000-000000000002/runs')).json()).items[0];
    mock.advance(4, run.run_id);
    const snap = (await (await mock.fetch(`/v1/runs/${run.run_id}/snapshot?environment=paper`)).json()) as any;
    expect(snap.phases.filter((p: any) => !p.started).every((p: any) => p.start_bar === null && p.end_bar === null)).toBe(true);
    expect(snap.plan).toBeNull();
    expect(snap.votes.map((v: any) => v.stance)).toEqual(Array(9).fill('standby').map((s, i) => (i === 0 || i === 1 ? 'support' : s)));
  });
});
