// @vitest-environment jsdom
/** The Room's view switch (v8 `room()`), `setRoomView`, `selectRunId`, and the phone DOM order (v8 #5, #6). */
import { act } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import type { Schemas } from '../../api/client';
import type { Mock } from '../../mocks';
import { resetUi, selectRunId, setRoomView, useUi, type UiState } from '../../room/uiState';
import { $, click, renderRoom, tick } from './helpers';

const paused = (m: Mock) => m.world!.runs.forEach((r) => (r.paused = true));
const seg = () => [...document.querySelectorAll<HTMLButtonElement>('.roomtop .seg button')];
const pressed = () => seg().map((b) => [b.textContent, b.getAttribute('aria-pressed')]);
const children = (sel: string) =>
  [...$(sel).children].map((c) => c.tagName.toLowerCase() + (c.className ? '.' + c.className.split(' ').join('.') : ''));

describe('the view switch', { timeout: 20_000 }, () => {
  test('four buttons with aria-pressed, in a labelled group', async () => {
    await renderRoom({ prepare: paused });
    expect($('.roomtop .seg').getAttribute('role')).toBe('group');
    expect($('.roomtop .seg').getAttribute('aria-label')).toBe('View');
    expect(seg().map((b) => [b.dataset.do, b.dataset.arg])).toEqual([
      ['roomView', 'live'],
      ['roomView', 'story'],
      ['roomView', 'team'],
      ['roomView', 'evidence'],
    ]);
    expect(pressed()).toEqual([['Live', 'true'], ['Story', 'false'], ['Crew', 'false'], ['Evidence', 'false']]);
    await click(seg()[1]!);
    expect(pressed()[1]).toEqual(['Story', 'true']);
    expect(document.querySelector('.roomgrid')).toBeNull();
  });

  test('the run head and the agent table render in every view; handles only in Live', async () => {
    await renderRoom({ prepare: paused });
    for (const b of [1, 2, 3, 0]) {
      await click(seg()[b]!);
      await tick();
      expect(document.querySelector('#roomLive .runhead')).not.toBeNull();
      expect($('#main details.card summary').textContent).toMatch(/^Who ran on which model in /);
      expect(!!document.querySelector('#roomLive .drag')).toBe(b === 0);
    }
  });

  test('a switch clears the candle filter; hover is ignored outside Live', async () => {
    await renderRoom({
      prepare: (m) => {
        m.approveSeed();
        m.advance(15);
        paused(m);
      },
    });
    await click($('[data-do="candle"][data-arg="12"]'));
    expect(document.querySelector('#clearFilter')).not.toBeNull();
    await click(seg()[2]!);
    await click(seg()[0]!);
    expect(document.querySelector('#clearFilter')).toBeNull();
  });

  test('setRoomView sets the view and, when given, the Crew selection', async () => {
    resetUi();
    let ui: UiState | undefined;
    const Probe = () => {
      ui = useUi();
      return null;
    };
    const { render } = await import('@testing-library/react');
    render(<Probe />);
    act(() => setRoomView('team', { crewSel: 5 }));
    expect([ui!.roomView, ui!.crewSel]).toEqual(['team', 5]);
    act(() => setRoomView('live'));
    expect([ui!.roomView, ui!.crewSel]).toEqual(['live', 5]);
    act(() => setRoomView('evidence', { crewSel: null }));
    expect([ui!.roomView, ui!.crewSel]).toEqual(['evidence', null]);
    act(() => resetUi());
    expect([ui!.roomView, ui!.crewSel]).toEqual(['live', null]);
  });
});

describe('selectRunId', { timeout: 20_000 }, () => {
  const run = (id: string, display: string) => ({ run_id: id, display_id: display }) as Schemas['Run'];
  const runs = [run('a', 'R-1041'), run('c', 'R-1043'), run('b', 'R-1042')];
  const ui = (patch: Partial<UiState>): UiState => ({
    runId: null,
    startedRunId: null,
    reload: 0,
    agent: 1,
    traceRole: 1,
    range: '1M',
    roomView: 'live',
    crewSel: null,
    ...patch,
  });
  test('the newest run when nothing is selected', () => expect(selectRunId(runs, ui({}))).toBe('c'));
  test('the selected run when it is listed', () => expect(selectRunId(runs, ui({ runId: 'b' }))).toBe('b'));
  test('a selected run that is not listed falls back to the newest', () => expect(selectRunId(runs, ui({ runId: 'z' }))).toBe('c'));
  test('a run just started here, before the list has it', () =>
    expect(selectRunId(runs, ui({ runId: 'n', startedRunId: 'n' }))).toBe('n'));
  test('no runs', () => {
    expect(selectRunId(undefined, ui({}))).toBeUndefined();
    expect(selectRunId([], ui({ runId: 'n', startedRunId: 'n' }))).toBe('n');
  });
});

describe('phone DOM order (v8 #5, #6)', { timeout: 20_000 }, () => {
  test('room top: label, .seg, .grow, then the button as a direct child', async () => {
    await renderRoom({ prepare: paused });
    expect(children('.roomtop')).toEqual(['label.dim', 'div.seg', 'span.grow', 'button.btn.primary']);
  });
  test('run head: .inst, .grow, the stats, then Flatten as a direct child', async () => {
    await renderRoom({ prepare: paused });
    const kids = children('#roomLive .runhead');
    expect(kids[0]).toBe('div.inst');
    expect(kids[1]).toBe('div.grow');
    expect(kids.slice(2, -1).every((k) => k === 'div.stat')).toBe(true);
    expect(kids.at(-1)).toBe('button.btn.danger');
    expect($('#roomLive .runhead .inst .sigil, #roomLive .runhead .inst .badge, #roomLive .runhead .inst span')).not.toBeNull();
  });
});
