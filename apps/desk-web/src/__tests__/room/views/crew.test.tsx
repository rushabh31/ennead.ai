/** Crew view: node words and "say" copy, selection through ui state, handoffs, controls, and the v8 phone skip. */
import { act, fireEvent, render } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { Ev, RoomData } from '../../../room/data';
import { resetUi } from '../../../room/uiState';
import { CREW_WORD } from '../../../room/views/copy';
import { CrewView, setCrewSel } from '../../../room/views/CrewView';
import { crewStateAt } from '../../../room/views/viewData';
import { handoff, seededRoom, thought, withExtras } from './fixtures';

let d: RoomData;
beforeEach(async () => {
  resetUi();
  d = await seededRoom('paper');
});
afterEach(() => {
  act(() => resetUi());
});

const noop = () => {};
const view = (x: RoomData, sh = x.rank, extra: Partial<Parameters<typeof CrewView>[0]> = {}) => (
  <CrewView
    d={x}
    known={x.rank}
    sh={sh}
    replaying={false}
    onScrub={noop}
    onFollow={noop}
    onPhase={noop}
    feedOpen={null}
    feedHot={null}
    onFeedOpen={noop}
    {...extra}
  />
);
const say = (role: number) => document.querySelector(`[data-node="${role}"] .csay`)!.textContent;
const youEv = (bar: number, title: string): Ev => ({ ...d.events[0]!, id: 9000 + bar, seq: 9000 + bar, bar, role: -2, kind: 'Answered', title, detail: '', qty: 0 });
const noYou = (x: RoomData): RoomData => ({ ...x, events: x.events.filter((e) => e.role !== -2), pending: false, auto: false, status: 'Open' });

describe('CrewView', () => {
  test('v8 subtitle, five stages, one node per role with the state word', () => {
    render(view(d));
    const last = Math.min(d.rank, d.bars.length - 1);
    expect(document.querySelector('[aria-label="Crew"] .cardhead small')!.textContent).toBe(
      `Work moves through five stages. Each card shows what that agent is thinking as of ${d.label(last)} ET. Select one for its reasoning and evidence.`,
    );
    expect([...document.querySelectorAll('.cstage')].map((s) => s.textContent)).toEqual([
      '1Brief',
      '2Research',
      '3Decide',
      '4Approve and send',
      '5Manage and review',
    ]);
    for (const role of [0, 1, 2, 3, 4, 5, 6, -2, -1, 7, 8]) {
      const n = document.querySelector<HTMLElement>(`[data-node="${role}"]`)!;
      const s = crewStateAt(d, role, d.rank);
      expect(n.querySelector('.cst')!.textContent).toBe(CREW_WORD[s]);
      expect(n.className.includes('off ')).toBe(s === 'queued');
      expect(n.getAttribute('aria-pressed')).toBe('false');
    }
  });

  test('a role says its latest thought, else its latest line, else "Not involved yet."', () => {
    const x = withExtras(d, { thoughts: [thought(1, 2, 1, 'first'), thought(2, 4, 1, 'second'), thought(3, 30, 1, 'future')] });
    render(view({ ...x, events: x.events.filter((e) => e.role !== 2) }, 10));
    expect(say(1)).toBe('second');
    const coord = d.events.filter((e) => e.role === 0 && e.bar <= 10).at(-1);
    expect(say(0)).toBe(coord ? coord.title + '.' : 'Not involved yet.');
    expect(say(2)).toBe('Not involved yet.');
  });

  // deviation: room-crew-you-approved-time
  test('every "You" branch', () => {
    const base = noYou(d);
    const { rerender } = render(view(base, 12));
    expect(say(-2)).toBe('Nothing needs you yet.');
    rerender(view({ ...base, pending: true, decisionBar: 10 }, 12));
    expect(say(-2)).toBe('The crew is waiting for your call.');
    rerender(view({ ...base, auto: true }, 12));
    expect(say(-2)).toBe('Not needed. The mandate allows automatic execution.');
    rerender(view({ ...base, events: [...base.events, youEv(10, 'Approved the paper order')] }, 12));
    expect(say(-2)).toBe(`You approved the order at ${d.label(10)}.`);
    expect(say(-2)).toBe('You approved the order at 10:10.');
    // the run's own approval time, not the reference's literal 10:10
    rerender(view({ ...base, events: [...base.events, youEv(11, 'You approved')] }, 12));
    expect(say(-2)).toBe('You approved the order at 10:11.');
    rerender(view({ ...base, events: [...base.events, youEv(10, 'Approved the paper order'), youEv(15, 'Flatten requested')] }, 16));
    expect(say(-2)).toBe(`You flattened the position at ${d.label(15)}.`);
    rerender(view({ ...base, events: [...base.events, youEv(10, 'Declined the proposal')] }, 12));
    expect(say(-2)).toBe('You declined. Nothing was sent.');
    rerender(view({ ...base, status: 'Declined', decisionBar: 10 }, 12));
    expect(say(-2)).toBe('You declined. Nothing was sent.');
  });

  test('handoffs newest first; selecting the Challenger filters them and opens its panel; a handoff jumps', () => {
    const onPhase = vi.fn();
    const x = withExtras(d, {
      handoffs: [handoff(0, 1, 3, 'Verify the release'), handoff(5, 6, 9, 'Gap risk', 'A gap loses more.', true), handoff(6, -2, 10, 'Asks for your call')],
    });
    render(view(x, 12, { onPhase }));
    const hands = () => [...document.querySelectorAll<HTMLButtonElement>('button.hand')];
    expect(hands().map((h) => h.querySelector('b')!.textContent)).toEqual(['Asks for your call', 'Gap risk', 'Verify the release']);
    expect(document.querySelector('.ctlrow .meta')!.textContent).toBe(`${d.label(12)} ET · 3 handoffs so far · latest: Planner → You, asks for your call`);
    expect(document.querySelector('[aria-label="Handoffs"] h2')!.textContent).toBe('Handoffs');
    expect(hands()[1]!.querySelector('.sev')!.textContent).toBe('Disagreement');
    fireEvent.click(document.querySelector('[data-node="5"]')!);
    expect(document.querySelector('[aria-label="Handoffs"] h2')!.textContent).toBe('Handoffs through Challenger');
    expect(hands()).toHaveLength(1);
    expect(document.querySelector('[data-node="5"]')!.getAttribute('aria-pressed')).toBe('true');
    expect(document.querySelector('section[aria-label="Challenger"] h2')!.textContent).toBe('Challenger');
    fireEvent.click(hands()[0]!);
    expect(onPhase).toHaveBeenCalledWith(9);
    // "All agents" clears the selection
    fireEvent.click(document.querySelector('section[aria-label="Challenger"] [data-do="teamNode"][data-arg=""]')!);
    expect(document.querySelector('section[aria-label="Challenger"]')).toBeNull();
  });

  // deviation: room-crew-thought-handoff-copy-real
  test('real-stack copy: one thought per role event and handoff labels that are event titles, shown verbatim', () => {
    // the real stack's shapes: the News analyst's one thought is its event summary; the 0→1 edge is labelled with
    // the event's display title ("Release verified"), where the mock serves the reference's "Verify the release"
    const summary = 'Two syndicated headlines point to the same issuer release. Counted once, not twice.';
    const x = withExtras(d, {
      thoughts: [thought(4, 4, 1, summary, { origin: 'model', untrusted: true })],
      handoffs: [handoff(0, 1, 4, 'Release verified', summary)],
    });
    render(view(x, 10));
    expect(say(1)).toBe(summary);
    const hand = document.querySelector('button.hand')!;
    expect(hand.querySelector('b')!.textContent).toBe('Release verified');
    expect(document.body.textContent).not.toContain('Verify the release');
    expect(document.querySelector('.ctlrow .meta')!.textContent).toBe(`${d.label(10)} ET · 1 handoff so far · latest: Coordinator → News, release verified`);
  });

  // deviation: room-crew-auto-sending-line-real
  test('real-stack copy on an automatic run: the Planning thought is the planner event summary, not the mock sentence', () => {
    // crates/storage runs_room.rs `thoughts()`: one thought per research role event, its summary, with no branch on the
    // mandate's authority. The fixture provider's planner summary (fixtures/earnings-session/session.json
    // fixture_provider_outputs.portfolio_planner.summary) is the same on a review and on an automatic run.
    const summary = 'Sized 40 whole shares at a $50.05 entry limit and $2,003 reservation.';
    render(view(withExtras(d, { thoughts: [thought(10, 10, 6, summary, { origin: 'fixture', untrusted: false })] }), 10));
    expect(say(6)).toBe(summary);
    expect(document.body.textContent).not.toContain('so I am sending it');
    expect(document.body.textContent).not.toContain('so I am asking you');
  });

  test('no handoffs: the empty copy and "0 handoffs so far"', () => {
    render(view(withExtras(d, { handoffs: [] }), 2));
    expect(document.querySelector('[aria-label="Handoffs"] .empty')!.textContent).toBe('No handoffs yet at this point in the run.');
    expect(document.querySelector('.ctlrow .meta')!.textContent).toBe(`${d.label(2)} ET · 0 handoffs so far`);
  });

  test('the agent panel reads ui crewSel: the gateway names its book and has no model block', () => {
    act(() => setCrewSel(-1));
    render(view(d));
    const p = document.querySelector('section[aria-label="Paper gateway"]')!;
    expect(p.querySelector('small')!.textContent).toBe('Sends orders and reports acknowledgements and fills');
    expect(p.querySelector('.quad')).toBeNull();
  });

  // deviation: room-crew-market-no-scrub
  test('replaying shows "Jump to latest"; a wall-clock run has no scrub', () => {
    const onFollow = vi.fn();
    const { rerender } = render(view(d, 5, { replaying: true, onFollow }));
    fireEvent.click(document.querySelector('#tfollow')!);
    expect(onFollow).toHaveBeenCalled();
    expect(document.querySelector('#scrub')).not.toBeNull();
    rerender(view({ ...d, wall: true }, 5));
    expect(document.querySelector('#scrub')).toBeNull();
    expect(document.body.textContent).not.toContain('Replay position');
    expect(document.querySelector('#tfollow')).toBeNull();
  });

  test('desktop: the links are measured from the cards', () => {
    const spy = vi.spyOn(Element.prototype, 'getBoundingClientRect');
    render(view(withExtras(d, { handoffs: [handoff(0, 1, 3, 'Verify the release')] })));
    expect(spy).toHaveBeenCalled();
    spy.mockRestore();
  });

  test('phone (v8): with svg.clinks display:none no rect is read, no link or chip is drawn, nothing throws', () => {
    const real = window.getComputedStyle.bind(window);
    const cs = vi.spyOn(window, 'getComputedStyle').mockImplementation((el: Element, pseudo?: string | null) => {
      const s = real(el, pseudo);
      if (el instanceof SVGElement && el.classList.contains('clinks')) return { ...s, display: 'none' } as CSSStyleDeclaration;
      return s;
    });
    const rect = vi.spyOn(Element.prototype, 'getBoundingClientRect');
    const x = withExtras(d, { handoffs: [handoff(0, 1, 3, 'a'), handoff(5, 6, 9, 'b', '', true)] });
    expect(() => render(view(x))).not.toThrow();
    expect(rect).not.toHaveBeenCalled();
    expect(document.querySelectorAll('svg.clinks path.cl, svg.clinks circle').length).toBe(0);
    expect(document.querySelector('#cchips')!.children.length).toBe(0);
    rect.mockRestore();
    cs.mockRestore();
  });
});
