// @vitest-environment jsdom
/** Ennead_10 `autoPanel`: the Desk card when nothing needs the person, its states, and the authority toggle. */
import { act, fireEvent, waitFor } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import { setEnvQuiet } from '../../theme/book';
import { $, driveWorld, renderDesk, settled } from './helpers';

const press = async (mock: Parameters<typeof settled>[0], el: Element) => {
  await act(async () => void fireEvent.click(el));
  await settled(mock);
};
const text = (sel: string) => document.querySelector(sel)?.textContent ?? '';
const auto = (m: Parameters<typeof settled>[0]) => (m.world!.mandates.find((x: any) => x.env === 'paper')!.authority = 'auto_paper');

describe('autoPanel: the authority pill', () => {
  test('review mandate: shield, "Review mode · asks before each order", toggle to automatic', async () => {
    await renderDesk('desk', driveWorld.quiet);
    expect(text('.clear .actions .pill')).toBe('Review mode · asks before each order');
    expect(document.querySelector('.clear .actions .pill')!.className).toBe('pill ');
    expect($('.clear [data-do=authToggle]').textContent).toBe('Let the crew trade on its own');
  });

  // deviation: desk-autopanel-mandate-arg (the mock keys mandates m1, m2, …)
  test('"Edit limits" and the authority toggle carry the server mandate id, not the mock key', async () => {
    const { mock } = await renderDesk('desk', driveWorld.quiet);
    const id = mock.world!.mandates.find((x: any) => x.env === 'paper')!.id;
    expect(id).not.toBe('m1');
    expect($('.clear [data-do=authToggle]').getAttribute('data-arg')).toBe(id);
    expect($('.clear [data-do=mandate]').getAttribute('data-arg')).toBe(id);
  });

  test('automatic mandate: spark, "Autonomous · inside your limits", vio pill, toggle to review', async () => {
    await renderDesk('desk', (m) => {
      driveWorld.quiet(m);
      auto(m);
    });
    const pill = $('.clear .actions .pill');
    expect(pill.textContent).toBe('Autonomous · inside your limits');
    expect(pill.classList.contains('vio')).toBe(true);
    expect($('.clear [data-do=authToggle]').textContent).toBe('Ask me before each order');
  });

  // deviation: desk-autopanel-research-only
  test('research-only mandate: no orders are sent and no toggle', async () => {
    await renderDesk('desk', (m) => {
      driveWorld.quiet(m);
      m.world!.mandates.find((x: any) => x.env === 'paper')!.authority = 'research_only';
    });
    expect(text('.clear .actions .pill')).toBe('Research only · no orders are sent');
    expect(document.querySelector('.clear [data-do=authToggle]')).toBeNull();
    expect($('.clear [data-do=mandate]').textContent).toBe('Edit limits');
  });
});

describe('autoPanel: the headline follows the run', () => {
  test('declined: "No trade was placed on KITE.", no live pill, "Start a new run"', async () => {
    await renderDesk('desk', driveWorld.quiet);
    expect(text('.clear h2')).toBe('No trade was placed on KITE.');
    expect(document.querySelector('.clear .pill.mint')).toBeNull();
    expect(text('.clear .asteps')).toContain('Research');
    expect($('.clear [data-do=newRun]').textContent).toBe('Start a new run');
    expect(document.querySelector('.clear [data-do=receipt]')).toBeNull();
  });

  // RunSnapshot.phases lists the planned phases too (started=false, no bars before the proposal): each is a step
  test('researching, before the proposal: every phase the server lists is a step and only Research is current', async () => {
    await renderDesk('desk', (m) => {
      const w = m.world!;
      const mandate = w.mandates.find((x: any) => x.env === 'paper')!;
      mandate.authority = 'auto_paper';
      w.runs.splice(w.runs.findIndex((r: any) => r.env === 'paper'), 1);
      w.newRun(mandate, w.fixture);
    });
    expect(text('.clear h2')).toBe('The crew is researching KITE.');
    expect([...document.querySelectorAll('.clear .asteps .astep')].map((e) => [e.textContent, e.className.trim()])).toEqual([
      ['Research', 'astep cur'], ['Decide', 'astep'], ['Enter', 'astep'], ['Manage', 'astep'], ['Exit', 'astep'],
    ]);
    expect(document.querySelectorAll('.clear .asteps i').length).toBe(4);
  });

  test('a run the spread gate stopped carries its reason code: the limits sentence, Research and Blocked done', async () => {
    await renderDesk('desk', (m) => {
      const w = m.world!;
      const mandate = w.mandates.find((x: any) => x.env === 'paper')!;
      w.runs.splice(w.runs.findIndex((r: any) => r.env === 'paper'), 1);
      const r = w.newRun(mandate, 'wide-spread-session');
      expect(w.runView(r)).toMatchObject({ status: 'Abstained', terminal_reason_code: 'SPREAD_LIMIT' });
    });
    expect(text('.clear h2')).toBe('The crew passed on KITE. One of your limits was not met.');
    expect([...document.querySelectorAll('.clear .asteps .astep')].map((e) => [e.textContent, e.className.trim()])).toEqual([
      ['Research', 'astep done'], ['Blocked', 'astep done'],
    ]);
  });

  test('open: holds N, P&L from the snapshot, live pill, Watch it live and Flatten position', async () => {
    await renderDesk('desk', driveWorld.active);
    expect(text('.clear h2')).toMatch(/^The crew holds 40 KITE and is managing it\. [+−]\$\d+\.\d\d so far\.$/);
    // deviation: desk-autopanel-live-pill (the server run clock decides, not a browser timer)
    expect(text('.clear .pill.mint')).toMatch(/^(Trading now|Paused)$/);
    expect($('.clear [data-do=openRun]').textContent).toBe('Watch it live');
    expect($('.clear [data-do=flatten]').textContent).toBe('Flatten position');
    expect(document.querySelectorAll('.clear .asteps .astep').length).toBeGreaterThan(1);
    expect(document.querySelectorAll('.clear .asteps i').length).toBe(document.querySelectorAll('.clear .asteps .astep').length - 1);
  });

  // deviation: desk-autopanel-closed-no-net (the net is on the receipt row; until it is read the headline names no amount)
  test('closed, the receipt row not read: no amount is invented', async () => {
    await renderDesk('desk', (m) => {
      driveWorld.closed(m);
      m.override('listReceipts', (b: any) => ({ ...b, items: [] }));
    });
    expect(text('.clear h2')).toBe('The crew closed KITE after every cost.');
    expect($('.clear [data-do=receipt]').textContent).toBe('See the receipt');
  });

  // deviation: desk-autopanel-accepted-no-qty (the quantity is the proposal's; without one the headline names none)
  test('accepted, the proposal not read: no quantity is invented', async () => {
    await renderDesk('desk', (m) => {
      driveWorld.quiet(m);
      m.override('listRuns', (b: any) => ({ ...b, items: b.items.map((r: any) => ({ ...r, status: 'Accepted', shares_held: 0 })) }));
      m.override('getRunSnapshot', (b: any) => ({ ...b, position: null, decision: b.decision ? { ...b.decision, proposal: null } : b.decision }));
    });
    expect(text('.clear h2')).toBe('The crew sent an order for KITE.');
  });

  test('closed: the receipt net and "See the receipt"', async () => {
    await renderDesk('desk', driveWorld.closed);
    await waitFor(() => expect(text('.clear h2')).toMatch(/^The crew closed KITE at [+−]\$\d+\.\d\d after every cost\.$/));
    expect($('.clear [data-do=receipt]').textContent).toBe('See the receipt');
    expect(document.querySelectorAll('.clear .asteps .astep.done').length).toBe(document.querySelectorAll('.clear .asteps .astep').length);
  });
});

describe('autoPanel: an abstained run says why by its reason code', () => {
  const abstained = (code: string | undefined, reason: string) => (m: Parameters<typeof settled>[0]) => {
    driveWorld.quiet(m);
    m.override('listRuns', (b: any) => ({
      ...b,
      items: b.items.map((r: any) => ({ ...r, status: 'Abstained', reason, ...(code ? { terminal_reason_code: code } : {}) })),
    }));
  };

  test('a limit or policy rejection: the mock sentence, in the mock h2', async () => {
    await renderDesk('desk', abstained('SPREAD_LIMIT', 'Spread exceeds the 15 bp ceiling.'));
    expect(text('.clear h2')).toBe('The crew passed on KITE. One of your limits was not met.');
  });

  // deviation: desk-autopanel-abstain-reason (a failure that is not a limit is never called one)
  test('a provider outage: the server own reason, never "one of your limits"', async () => {
    await renderDesk('desk', abstained('PROVIDER_OUTAGE', 'The model provider did not answer'));
    expect(text('.clear h2')).toBe('The crew passed on KITE. The model provider did not answer.');
  });

  test('no code on the run: the server own reason', async () => {
    await renderDesk('desk', abstained(undefined, 'The research deadline passed.'));
    expect(text('.clear h2')).toBe('The crew passed on KITE. The research deadline passed.');
  });
});

describe('autoPanel: the limits', () => {
  test('four tiles in a quad4, money from the mandate', async () => {
    await renderDesk('desk', driveWorld.quiet);
    expect(document.querySelector('.clear .eyebrow')!.textContent).toBe('The limits you set · the crew cannot trade outside them');
    const quad = $('.clear .quad.quad4');
    expect([...quad.children].map((c) => c.textContent)).toEqual(['Capital$2,050.00', 'Loss per trade$25.00', 'Gap stress$55.00', 'Loss per day$100.00']);
  });
});

describe('autoPanel: the authority toggle', () => {
  test('paper: updates and activates the mandate, then says what happens from the next run', async () => {
    const { mock } = await renderDesk('desk', driveWorld.quiet);
    await press(mock, $('.clear [data-do=authToggle]'));
    const patch = mock.calls.find((c) => c.operation === 'patchMandate')!;
    expect(patch.body).toMatchObject({ authority: 'auto_paper', reason: 'Authority changed from the Desk' });
    expect(mock.calls.some((c) => c.operation === 'activateMandate')).toBe(true);
    await waitFor(() => expect(text('#toast')).toBe('The crew will trade on its own from the next run.'));
    await waitFor(() => expect($('.clear [data-do=authToggle]').textContent).toBe('Ask me before each order'));
    await press(mock, $('.clear [data-do=authToggle]'));
    await waitFor(() => expect(text('#toast')).toBe('The crew will ask you before each order from the next run.'));
    // deviation: mandate-save-activity (the mock server writes the server's rows: an edit that changes the terms, then
    // the activation; the reference writes one "Mandate saved" row, and "Authority set to" for the toggle)
    const lines = (mock.world!.activity as { message: string }[]).map((a) => a.message);
    expect(lines.filter((x) => / · Mandate edited by /.test(x))).toHaveLength(2);
    expect(lines.filter((x) => / · Mandate saved$/.test(x))).toHaveLength(2);
    expect(lines.some((x) => x.includes('Authority set to'))).toBe(false);
  });

  test('a refused update changes nothing and shows the server message, not the success toast', async () => {
    const { mock } = await renderDesk('desk', driveWorld.quiet);
    mock.override('patchMandate', () => {
      throw Object.assign(new Error('Refused'), { status: 422, code: 'VALIDATION', message: 'Refused' });
    });
    await press(mock, $('.clear [data-do=authToggle]'));
    expect(text('#toast')).not.toContain('from the next run');
    expect(mock.calls.some((c) => c.operation === 'activateMandate')).toBe(false);
  });

  // R-H 9: the book is the store's. With the switch a frame away from the store, a live mandate still gets the link.
  // deviation: desk-autopanel-live-toggle-link
  test('live book with the switch out of step: still the link, never the paper button', async () => {
    await renderDesk(
      'desk',
      (m) => {
        const w = m.world!;
        w.decline(w.runs.find((r: any) => r.env === 'live')!);
      },
      'live',
    );
    act(() => setEnvQuiet('paper'));
    expect(document.querySelector('.clear [data-do=authToggle]')).toBeNull();
    const link = [...document.querySelectorAll('.clear a.btn')].find((a) => /Let the crew trade on its own|Ask me before each order/.test(a.textContent ?? ''));
    expect(link?.getAttribute('href')).toBe('#golive');
    act(() => setEnvQuiet('live'));
  });

  test('live book: the control is a link to Live access with the same label, never a button', async () => {
    await renderDesk(
      'desk',
      (m) => {
        const w = m.world!;
        w.decline(w.runs.find((r: any) => r.env === 'live')!);
      },
      'live',
    );
    expect(document.querySelector('.clear [data-do=authToggle]')).toBeNull();
    const link = [...document.querySelectorAll('.clear a.btn')].find((a) => /Let the crew trade on its own|Ask me before each order/.test(a.textContent ?? ''));
    expect(link?.getAttribute('href')).toBe('#golive');
  });
});
