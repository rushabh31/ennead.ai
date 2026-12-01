// @vitest-environment jsdom
/** The v8 call card: crew terms and a draft, against the reference; the vote overlay; every figure is the server's point. */
import { act, fireEvent } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import { ennead } from '../ennead-ref';
import { $, firstDiff, normalize, renderRoom, settled, tick } from './helpers';
import { APP_ONLY, BOTH, REF_ONLY } from './shared';
import { fixtureGrid } from './grid';

/**
 * Deviation room-plan-text-not-rewritten: the reference's `planText` rewrites recorded text (the thesis bullet, the
 * Challenger's dissent) to the draft stop; the app keeps the crew's recorded values.
 */
const PLAN_TEXT: [RegExp, string][] = [
  [/A one-minute close is below 49\.\d\d/g, 'A one-minute close is below STOP'],
  [/Kept the \$49\.\d\d stop/g, 'Kept the $STOP stop'],
  [/Stop \$49\.\d\d\./g, 'Stop $STOP.'],
  [/morning low at \$49\.\d\d/g, 'morning low at $STOP'],
  [/A gap to \$48\.\d\d would lose \$4\d\.\d\d/g, 'A gap to $GAP would lose $LOSS'],
];

async function compareMain(patch: (r: Record<string, any>) => void) {
  const ref = await ennead({ route: 'room', patch: (s) => patch(s.runs[0]) });
  const app = normalize($('#main').innerHTML, [...BOTH, ...APP_ONLY, ...PLAN_TEXT]);
  const want = normalize(ref.main(), [...BOTH, ...REF_ONLY, ...PLAN_TEXT]);
  ref.close();
  return firstDiff(app, want);
}

const paused = (m: { world?: { runs: { paused: boolean }[] } | null }) => m.world!.runs.forEach((r) => (r.paused = true));
const voteColours = () =>
  [...document.querySelectorAll('.votes > span')].map((s) => /--v:\s*([^;]+)/.exec(s.getAttribute('style') ?? '')?.[1]?.trim() ?? '');

describe('the v8 call card', { timeout: 20_000 }, () => {
  // deviation: room-call-standing-summary (the standing objection is the server's RoomDissent.summary)
  test('the crew point: handles, the risk:reward eyebrow, three segments, the standing objection', async () => {
    await renderRoom({ prepare: paused });
    const card = $('.callcard');
    expect($('#drag-stop').getAttribute('aria-label')).toBe('Stop at 49.50. Drag, or use the up and down arrow keys, to change it.');
    expect($('#drag-t2').textContent).toBe('Target 2');
    expect(card.textContent).toContain('Risk against reward · 1.4 to 1');
    expect(card.querySelectorAll('.rr i')).toHaveLength(3);
    expect($('.callcard .rr + .row').textContent).toBe('−$24.80+$18.00 at T1 · +$16.05 at T2');
    expect(card.textContent).not.toContain('crew proposed');
    expect(card.querySelector('.draghint')?.textContent).toBe(
      'Negotiate it: drag the Stop or Target 2 handle on the chart and watch these numbers and the crew’s view update.',
    );
    expect(await compareMain(() => {})).toBe('');
  });

  // deviation: room-call-standby-count (the standby count is the server votes' standby, here 2)
  test('a draft (stop 49.45): the blocking issue recolours the planner, Approve is disabled, no duplicate Notice', async () => {
    await renderRoom({ prepare: paused });
    const before = voteColours();
    await act(async () => void fireEvent.keyDown($('#drag-stop'), { key: 'ArrowDown' }));
    await tick();
    const card = $('.callcard');
    const p = fixtureGrid().points.find((x) => x.stop_trigger === '49.45' && x.target2 === '51.10')!;
    expect(card.querySelector('.quad em')?.textContent).toBe('crew proposed $49.50');
    expect(card.textContent).toContain('−$' + p.planned_loss);
    expect(card.textContent).toContain('If it gaps to $' + p.stress_exit_price);
    expect(card.textContent).toContain('Risk against reward · ' + p.risk_reward_label);
    expect(card.querySelector('.issue.block')?.textContent).toBe('Portfolio planner: ' + p.issues[0]!.text);
    // the overlay recolours the planner; the server's votes are unchanged
    expect(voteColours()[6]).toBe('var(--red)');
    expect(before[6]).toBe('var(--green)');
    expect(card.querySelector('.votes + .dim')?.textContent).toBe('5 support · 2 object · 2 on standby');
    expect(card.querySelector('.callbtn.yes')).toHaveProperty('disabled', true);
    expect(card.querySelector('.notice')).toBeNull();
    expect(card.querySelector('.draghint')?.textContent).toBe('You changed the crew’s plan.Reset to the crew’s plan');
    expect($('#drag-stop').getAttribute('aria-label')).toContain('Stop at 49.45.');
    expect(await compareMain((r) => (r.plan = { stop: 49.45, t2: 51.1 }))).toBe('');
    // reset returns to the crew
    await act(async () => void fireEvent.click($('[data-do="planReset"]')));
    expect($('.callcard').textContent).not.toContain('crew proposed');
    expect($('.callcard .callbtn.yes')).toHaveProperty('disabled', false);
  });

  // deviation: room-plan-t2-advisory-text
  test('a T2 draft: the server advisory recolours the quant researcher amber', async () => {
    const { mock } = await renderRoom({ prepare: paused });
    for (let i = 0; i < 2; i++) await act(async () => void fireEvent.keyDown($('#drag-t2'), { key: 'ArrowUp' }));
    await settled(mock);
    const p = fixtureGrid().points.find((x) => x.stop_trigger === '49.50' && x.target2 === '51.20')!;
    expect($('.callcard .rr + .row').textContent).toBe(`−$24.80+$18.00 at T1 · +$${p.reward_target2} at T2`);
    expect($('.callcard .issues').textContent).toContain('Quant researcher: ' + p.issues[0]!.text);
    expect($('.callcard .issues').textContent).toContain('A final target of $51.20 is beyond the move the model supports.');
    expect(voteColours()[3]).toBe('var(--amber)');
    expect($('.callcard .callbtn.yes')).toHaveProperty('disabled', false);
    expect($('#drag-t2').getAttribute('aria-label')).toContain('Target 2 at 51.20.');
  });
});
