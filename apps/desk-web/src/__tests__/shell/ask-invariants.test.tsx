// @vitest-environment jsdom
/** Ask never approves, declines, executes a flatten or unlocks live, and never does money arithmetic (E §9.3). */
import { render } from '@testing-library/react';
import { afterEach, describe, expect, test, vi } from 'vitest';
import { copy } from '../../copy';
import { negotiationOf, primePlanOptions, resetNegotiation } from '../../room/negotiation';
import { ASK_ACTIONS, runAskAction, type AskActionDeps } from '../../shell/ask/actions';
import { answerFor } from '../../shell/ask/answer';
import { AskEntryView } from '../../shell/ask/AskDialog';
import { applyPlanEditSeam, type AskData } from '../../shell/ask/data';
import { routeAsk } from '../../shell/ask/router';
import { CTX, DISSENT_V1, EXTRAS, RISK_NOW, RUN, VLTA, base, evidence, planOptions } from './ask-fixtures';
import { resolveGridPrice } from '../../room/negotiation';

const sources = import.meta.glob('../../shell/ask/*.{ts,tsx}', { query: '?raw', import: 'default', eager: true }) as Record<string, string>;

/** a deterministic pool of questions (LCG, seed 42) */
function questions(n: number): string[] {
  const words = ['approve', 'decline', 'buy', 'send', 'unlock', 'go live', 'move', 'stop', 'target', 'to', '49.60', '51.20', '12', 'why', 'skip', 'VLTA', 'KITE', 'orlin', 'news', 'risk', 'worst', 'cost', 'models', 'pause', 'halt', 'flatten', 'sell everything', 'challenger', 'strategy', 'profit', 'live', 'access', 'it', 'now', 'please', 'decision', 'the', 'perf', 'audit'];
  let x = 42;
  const next = () => (x = (x * 1103515245 + 12345) % 2147483648);
  return Array.from({ length: n }, () => Array.from({ length: 1 + (next() % 5) }, () => words[next() % words.length]).join(' '));
}

function rich(over: Partial<AskData> = {}): AskData {
  const options = planOptions();
  const { evidence: ev, sourceLines } = evidence();
  return base({
    plan: { options, current: options.crew, resolution: resolveGridPrice(options, 'stop', '49.60') },
    candidate: VLTA,
    evidence: ev,
    sourceLines,
    risk: { risk_now: RISK_NOW, point: options.crew, cash_reservation: '2003.00', entryWorking: false },
    needs: ['Approve or decline a paper order'],
    cost: { settled: '0.67', roles: [{ role: 5, cost: '0.15' }], est_cost_per_run: '0.84' },
    dissents: [DISSENT_V1],
    extras: EXTRAS,
    pnl: { equity: '25884.60', closed_trades: 0, net: '0.00', held_qty: 40 },
    held_qty: 40,
    ...over,
  });
}

afterEach(() => resetNegotiation());

describe('the action whitelist', () => {
  test('about 200 seeded questions and the chips: every action is whitelisted, no control approves or unlocks', () => {
    const qs = [...copy.ask.chips, ...questions(200), 'approve it', 'unlock live access', 'go live now', 'decline the trade'];
    for (const q of qs) {
      for (const d of [rich(), rich({ pending: false }), rich({ env: 'live' })]) {
        const a = answerFor(routeAsk(q, CTX), d);
        for (const x of a.actions) expect(ASK_ACTIONS).toContain(x.do);
        const { container, unmount } = render(<AskEntryView e={{ id: 1, a }} run={() => {}} />);
        for (const el of container.querySelectorAll('[data-do]')) expect(el.getAttribute('data-do')).not.toMatch(/approve|decline|unlock|golive/i);
        for (const el of container.querySelectorAll('a[href]')) {
          // the only way toward Live access is the screen-name link (navigation), never an action
          if (el.getAttribute('href') === '#golive') expect(el.textContent).toBe('Live access');
        }
        unmount();
      }
    }
  }, 60_000); // about 800 renders: slow on a loaded machine

  test('actions.ts imports nothing that can move a trade', () => {
    const src = Object.entries(sources).find(([k]) => k.endsWith('/actions.ts'))![1];
    const imports = src.split('\n').filter((l) => /^\s*import\b/.test(l));
    expect(imports.every((l) => /^import type\b/.test(l))).toBe(true);
    expect(src).not.toMatch(/approveDecision|declineDecision|executeFlatten|unlockLiveAccess|api\/client|FlattenDialog/);
  });

  test('no Ask file calls approve, decline, execute flatten or unlock', () => {
    for (const [file, src] of Object.entries(sources)) {
      expect(src, file).not.toMatch(/approveDecision|declineDecision|executeFlatten|unlockLiveAccess|putLiveAccess/);
    }
  });

  test('askApply sets the client draft and sends nothing', async () => {
    const fetchSpy = vi.spyOn(globalThis, 'fetch');
    primePlanOptions(RUN.run_id, planOptions());
    const deps: AskActionDeps = {
      applyPlanEdit: applyPlanEditSeam,
      setRoomView: vi.fn(),
      openRun: vi.fn(),
      openCandidate: vi.fn(),
      openFlatten: vi.fn(),
      pauseEntries: vi.fn(async () => {}),
      closeDialog: vi.fn(),
      go: vi.fn(),
      toast: vi.fn(),
      say: vi.fn(),
      messages: { applied: copy.ask.applied, paused: copy.ask.paused },
    };
    await runAskAction({ do: 'askApply', runId: RUN.run_id, kind: 'stop', price: '49.60' }, deps);
    expect(fetchSpy).not.toHaveBeenCalled();
    expect(negotiationOf(RUN.run_id).draft).toEqual({ stop: '49.60', target2: '51.10' });
    expect(deps.setRoomView).toHaveBeenCalledWith('live');
    expect(deps.go).toHaveBeenCalledWith('room');
    expect(deps.toast).toHaveBeenCalledWith('Applied to the proposal. Review it before you approve.');
    expect(deps.pauseEntries).not.toHaveBeenCalled();
    // off the grid: nothing is set, the reason is said
    await runAskAction({ do: 'askApply', runId: RUN.run_id, kind: 'stop', price: '49.62' }, deps);
    expect(deps.say).toHaveBeenCalledTimes(1);
    fetchSpy.mockRestore();
  });

  // deviation shell-ask-pause-only: the button never resumes, even when everything is already paused
  test('flatten only opens the review; pause only pauses', async () => {
    const deps = {
      openFlatten: vi.fn(),
      pauseEntries: vi.fn(async () => {}),
      toast: vi.fn(),
      messages: { applied: '', paused: copy.ask.paused },
    } as unknown as AskActionDeps;
    await runAskAction({ do: 'flatten', runId: RUN.run_id, displayId: 'R-1042', label: 'Review flatten' }, deps);
    expect(deps.openFlatten).toHaveBeenCalledWith(RUN.run_id);
    await runAskAction({ do: 'guardPause' }, deps);
    await runAskAction({ do: 'guardPause' }, deps);
    expect(deps.pauseEntries).toHaveBeenCalledTimes(2);
    expect(deps.toast).toHaveBeenLastCalledWith('New entries paused. Open positions keep their protection.');
  });
});

describe('no floats, no markup injection', () => {
  test('shell/ask has no parseFloat, Number(, unary plus on a value, toFixed or dangerouslySetInnerHTML', () => {
    for (const [file, src] of Object.entries(sources)) {
      const code = src.replace(/\/\*[\s\S]*?\*\//g, '').replace(/\/\/.*$/gm, '');
      expect(code, file).not.toMatch(/parseFloat|parseInt|Number\(|toFixed|dangerouslySetInnerHTML|innerHTML/);
      expect(code, file).not.toMatch(/[=(,:?]\s*\+\s*[A-Za-z_(]/);
    }
  });
});
