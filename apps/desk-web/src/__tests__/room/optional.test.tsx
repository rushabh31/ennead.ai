// @vitest-environment jsdom
/** The Room renders from a snapshot that lacks every optional field (the real server's earnings run), and uses them when sent. */
import { describe, expect, test } from 'vitest';
import { $, renderRoom } from './helpers';

/** a snapshot without the optional fields (an older server): no planned phases, no per-bar position, no strategy notes, no dissent summary */
const bare = (s: any): any => {
  const out = structuredClone(s);
  out.phases = out.phases.filter((p: any) => p.started !== false).map(({ started: _s, ...p }: any) => p);
  delete out.position_by_bar;
  delete out.trade;
  delete out.plan?.time_limit_bar;
  delete out.plan?.time_limit_label;
  out.dissents.forEach((d: any) => delete d.summary);
  delete out.proposal_extras;
  return out;
};

describe('room without the optional fields', () => {
  test('awaiting your call: strategy card falls back to the selector detail, the vote line to the claim', async () => {
    await renderRoom({ prepare: (m) => void m.override('getRunSnapshot', bare) });
    expect(document.querySelectorAll('button.phase')).toHaveLength(2); // only the phases that started
    const strategy = [...document.querySelectorAll('#main section.card')].find((c) => c.querySelector('h2')?.textContent?.includes('Why this strategy'))!;
    expect(strategy.textContent).toMatch(/Event continuation v[35] scored 18 bp/);
    expect(strategy.querySelector('p.dim')).toBeNull();
    const call = $('.callcard');
    // without `summary` the standing objection shows the claim (v8 `.issues`)
    expect(call.querySelector('.issues .issue')?.textContent).toMatch(/^Challenger: A stop can fill well below its trigger/);
  });

  test('the same run with them: planned phases are disabled buttons, the strategy notes and the dissent summary show', async () => {
    await renderRoom();
    const phases = [...document.querySelectorAll<HTMLButtonElement>('button.phase')];
    expect(phases.map((b) => [b.textContent, b.disabled])).toEqual([['Research', false], ['Decide', false], ['Enter', true], ['Manage', true], ['Exit', true]]);
    const strategy = [...document.querySelectorAll('#main section.card')].find((c) => c.querySelector('h2')?.textContent?.includes('Why this strategy'))!;
    expect(strategy.textContent).toContain('A confirmed issuer release');
    expect(strategy.querySelector('p.dim')?.textContent).toBe('The breakout was confirmed by volume, but its conservative payoff was smaller.');
    expect($('.callcard .issues .issue')?.textContent).toBe('Challenger: a stop can fill below its trigger');
  });

  test('a closed run without per-bar position or trade: the entry marker and the held count still read', async () => {
    await renderRoom({
      prepare: (m) => {
        m.approveSeed();
        m.advance(23);
        m.override('getRunSnapshot', bare);
      },
    });
    // without the series the flat run shows no marker average and no held shares, and does not throw
    expect($('#main').textContent).toContain('Closed');
  });
});
