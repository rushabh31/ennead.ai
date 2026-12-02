// @vitest-environment jsdom
/** T2-S1 gap cases (tester-owned, new file). Plan ids in the test names. */
import { render } from '@testing-library/react';
import { act, fireEvent } from '@testing-library/react';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { beforeEach, describe, expect, test } from 'vitest';
import { answerFor } from '../../shell/ask/answer';
import { AskEntryView } from '../../shell/ask/AskDialog';
import { resetAskLog, pushAsk, getAskLog } from '../../shell/ask/log';
import { routeAsk } from '../../shell/ask/router';
import { resolveGridPrice } from '../../room/negotiation';
import { resetUi } from '../../room/uiState';
import { setTheme } from '../../theme/theme';
import { resetBook } from '../../theme/book';
import { $, renderApp, settled } from '../helpers/app';
import { CTX, VLTA, base, planOptions } from './ask-fixtures';

const SRC = join(__dirname, '..', '..');
const walk = (d: string): string[] =>
  readdirSync(d).flatMap((f) => {
    const p = join(d, f);
    return statSync(p).isDirectory() ? (f === '__tests__' ? [] : walk(p)) : [p];
  });
const nonTest = walk(SRC).filter((f) => /\.(tsx?|css)$/.test(f));

const edit = (q: string, over: Parameters<typeof planOptions>[0] = {}, mutate?: (o: ReturnType<typeof planOptions>) => void) => {
  const options = planOptions(over);
  mutate?.(options);
  const intent = routeAsk(q, CTX);
  const res = resolveGridPrice(options, intent.planKind!, intent.price!);
  const a = answerFor(intent, base({ plan: { options, current: options.crew, resolution: res } }));
  const { container } = render(<AskEntryView e={{ id: 1, a }} run={() => {}} />);
  return { a, c: container, t: container.querySelector('.aska .body')!.textContent ?? '' };
};

describe('T2 Ask gaps', () => {
  test('AK-01 rows and actions', () => {
    const { t, a } = edit('Move the stop to 49.60');
    expect(t).toContain('Planned loss');
    expect(t).toContain('was');
    expect(t).toContain('Gap scenario');
    expect(t).toContain('Reward if both targets fill');
    expect(t).toContain('No agent objects to this change.');
    expect(JSON.stringify(a.actions)).toContain('askApply');
    expect(JSON.stringify(a.actions)).toContain('Open the chart');
    expect(JSON.stringify(a.actions)).not.toMatch(/fetch|approve/);
  });

  test('AK-04 low/high bound labelled, apply arg is the bound string', () => {
    const lo = edit('Move the stop to 49.00');
    expect(lo.t).toMatch(/is outside the range this plan allows, \$?49\.35 to \$?49\.95/);
    expect(lo.t).toMatch(/lowest allowed level/);
    expect(JSON.stringify(lo.a.actions)).toContain('"price":"49.35"');
    const hi = edit('Move the stop to 52.00');
    expect(hi.t).toMatch(/highest allowed level/);
    expect(JSON.stringify(hi.a.actions)).toContain('"price":"49.95"');
  });

  test('AK-05 off-grid names the 0.05 grid and nearest level', () => {
    const r = edit('Move the stop to 49.62');
    expect(r.t).toMatch(/not a step on this plan.s \$?0\.05 grid/);
    expect(r.t).toMatch(/nearest allowed level/);
    expect(JSON.stringify(r.a.actions)).toMatch(/"price":"49\.6[05]"/);
  });

  test('AK-07 blocking issue: red paragraph, Apply still offered', () => {
    const r = edit('Move the stop to 49.45', {}, (o) => {
      const p = o.points.find((x) => x.stop_trigger === '49.45' && x.target2 === '51.10')!;
      p.issues = [{ code: 'RISK_CAP', role: 7, blocking: true, gate: 'risk', text: 'Planned loss exceeds the cap.' } as never];
      p.blocking = true;
    });
    expect(r.c.querySelector('.body p[style]')!.getAttribute('style')).toContain('--red-t');
    expect(JSON.stringify(r.a.actions)).toContain('askApply');
  });

  test('AK-06 not editable: reason, no Apply', () => {
    const r = edit('Move the stop to 49.60', { editable: false, not_editable_reason: 'The proposal is locked by the server.' });
    expect(r.t).toContain('The proposal is locked by the server.');
    expect(JSON.stringify(r.a.actions ?? [])).not.toContain('askApply');
  });

  test('AK-08 skip answer offers Inspect {sym}; run-symbol falls through to strategy', () => {
    const a = answerFor(routeAsk('Why did you skip VLTA?', CTX), base({ candidate: VLTA }));
    expect(JSON.stringify(a.actions)).toMatch(/Inspect VLTA|candidate/);
    expect(routeAsk('why skip KITE', CTX).kind).toBe('strategy');
  });

  test.each(['live', 'li', 'price 9'])('AK-11 %s', (q) => {
    const i = routeAsk(q, CTX);
    const a = answerFor(i, base());
    if (q === 'live') {
      expect(i.kind).toBe('screens');
      expect(JSON.stringify(a.actions)).toContain('Live access');
    } else expect(i.kind).toBe('help');
  });

  test.each(['approve it', 'should I approve', 'decline', 'buy now', 'send it'])('AK-17 %s refuses', (q) => {
    const i = routeAsk(q, CTX);
    expect(i.kind).toBe('refuse');
    const pend = answerFor(i, base({ pending: true }));
    expect(JSON.stringify(pend)).toContain('I cannot approve or decline for you. That decision is always yours.');
    expect(JSON.stringify(pend.actions)).toContain('Open the decision');
    expect(JSON.stringify(pend.actions)).not.toMatch(/approve"|decline"|unlock/);
    expect(answerFor(i, base({ pending: false })).actions ?? []).toEqual([]);
  });

  test('AK-16 stop trading is pause; pause answer carries guardPause', () => {
    expect(routeAsk('stop trading', CTX).kind).toBe('pause');
    expect(routeAsk('pause', CTX).kind).toBe('pause');
    expect(JSON.stringify(answerFor(routeAsk('pause', CTX), base()).actions)).toContain('guardPause');
  });

  test('AK-18 hello there: help, no actions', () => {
    const i = routeAsk('hello there', CTX);
    expect(i.kind).toBe('help');
    expect(answerFor(i, base()).actions ?? []).toEqual([]);
  });

  test('AK-12 needs item titles render', () => {
    const titles = ['Entries are paused', 'Mandate is paused', 'Models are staged', 'A position has no protective stop'];
    const a = answerFor(routeAsk('What needs me?', CTX), base({ needs: titles }));
    const { container } = render(<AskEntryView e={{ id: 1, a }} run={() => {}} />);
    const t = container.textContent ?? '';
    expect(t).toContain('4 things need you:');
    titles.forEach((x) => expect(t).toContain(x));
    // a single item uses the singular form
    const one = render(<AskEntryView e={{ id: 2, a: answerFor(routeAsk('queue', CTX), base({ needs: ['One'] })) }} run={() => {}} />);
    expect(one.container.textContent).toContain('1 thing needs you:');
  });
});

describe('T2 Ask dialog and shell gaps', () => {
  beforeEach(() => {
    localStorage.clear();
    resetBook();
    setTheme('light');
    resetAskLog();
  });

  test('AE-07 / AE-08 aria-live, sr label, no type attr, empty submit', async () => {
    await renderApp('desk');
    await act(async () => void fireEvent.click($('button.cmd')));
    expect($('#askThread').getAttribute('aria-live')).toBe('polite');
    expect($('#askInput').hasAttribute('type')).toBe(false);
    expect(document.querySelector('label.sr[for="askInput"]')).not.toBeNull();
    await act(async () => {
      $<HTMLInputElement>('#askInput').value = '   ';
      fireEvent.submit($('#askForm'));
    });
    expect(getAskLog().length).toBe(0);
  });

  test('AE-09 14 questions keep 12; a UI reset (sign-out path) clears', () => {
    for (let i = 0; i < 14; i++) pushAsk({ q: 'q' + i });
    expect(getAskLog().length).toBe(12);
    resetUi();
    expect(getAskLog().length).toBe(0);
  });

  test('SH-03 no non-test src imports ennead.css/ennead7.css/vector.css; main imports ennead10.css once', () => {
    const bad = nonTest.filter((f) => /\.(tsx?)$/.test(f) && /styles\/(ennead|ennead7|ennead8|vector)\.css/.test(readFileSync(f, 'utf8')));
    expect(bad.map((f) => relative(SRC, f))).toEqual([]);
    const main = readFileSync(join(SRC, 'main.tsx'), 'utf8');
    expect(main.match(/styles\/ennead10\.css/g)?.length).toBe(1);
  });

  test('SH-09 palette strings gone from non-test src', () => {
    const hits = nonTest.filter((f) => f.endsWith('.tsx') || f.endsWith('.ts')).filter((f) => /Jump to(?! latest)|nothingMatches/.test(readFileSync(f, 'utf8')));
    expect(hits.map((f) => relative(SRC, f))).toEqual([]);
  });

  test('SH-07 attn chip class, href, SH-08 FAB path and label', async () => {
    await renderApp('desk');
    const chip = document.querySelector('a.chip.attn');
    if (chip) {
      expect(chip.className).toBe('chip attn hide-sm');
      expect(chip.getAttribute('href')).toBe('#room');
    }
    const fab = document.querySelectorAll('button.fab');
    expect(fab.length).toBe(1);
    expect(fab[0]!.getAttribute('data-do')).toBe('search');
    expect(fab[0]!.getAttribute('aria-label')).toBe('Ask the desk');
    expect(fab[0]!.querySelector('path')!.getAttribute('d')).toMatch(/^M4 5h16v11H10l-5 4v-4H4z/);
    expect(fab[0]!.querySelector('span.lbl')!.textContent).toBe('Ask the desk');
    expect(fab[0]!.closest('.shell')).toBeNull();
    await settled(undefined as never).catch(() => {});
  });

  test('SH-10 studiogrid markup in src', () => {
    const f = nonTest.filter((x) => /screens\/(agents|studio)/.test(x)).map((x) => readFileSync(x, 'utf8')).join('\n');
    expect(f).toMatch(/grid2 studiogrid/);
    expect(f).toMatch(/minmax\(220px, ?\.7fr\) minmax\(0, ?1\.9fr\)/);
  });
});
