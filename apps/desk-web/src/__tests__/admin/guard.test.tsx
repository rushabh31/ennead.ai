// @vitest-environment jsdom
import { describe, expect, test } from 'vitest';
import { $, click, mainHtml, mountRoute, reference, sameMarkup, settled, toastText } from './helpers';

const btn = (action: string) => $<HTMLButtonElement>(`#main [data-do=${action}]`);
const guardsOf = (mock: Awaited<ReturnType<typeof mountRoute>>['mock']) => mock.calls.filter((c) => c.operation === 'putAccountGuards');

describe('safety controls: markup', () => {
  test.each(['light', 'dark'] as const)('matches the reference (%s)', async (theme) => {
    const ref = await reference('guard', { theme });
    await mountRoute('guard', { theme });
    sameMarkup(mainHtml(), ref.main());
  });
});

describe('safety controls: the live book', () => {
  const liveId = '00000000-0000-4000-8000-000000000004';
  test.each(['light', 'dark'] as const)('matches the reference (%s)', async (theme) => {
    const ref = await reference('guard', { theme, env: 'live' });
    await mountRoute('guard', { theme, env: 'live' });
    // the one required addition: the three guards the server refuses to switch off are disabled
    sameMarkup(mainHtml(), ref.main(), [[/(data-arg="(?:stale|uncovered|expiry)")/g, '$1 disabled=""']]);
  });

  test('reads and writes the live account, and the server locks three guards', async () => {
    const { mock } = await mountRoute('guard', { env: 'live' });
    const reads = mock.calls.filter((c) => c.operation === 'getAccountGuards' || c.operation === 'listOrders');
    expect(reads.length).toBeGreaterThan(0);
    expect(reads.at(-1)!.url).toContain(liveId);
    for (const arg of ['stale', 'uncovered', 'expiry']) {
      const s = $<HTMLButtonElement>(`#main [data-do=liveAuto][data-arg=${arg}]`);
      expect(s.disabled).toBe(true);
      expect(s.getAttribute('aria-checked')).toBe('true');
    }
    expect($<HTMLButtonElement>('#main [data-do=liveAuto][data-arg=dayloss]').disabled).toBe(false);
    await click($('#main [data-do=guardPause]'));
    await settled(mock);
    const pause = mock.calls.filter((c) => c.operation === 'pauseAccount');
    expect(pause).toHaveLength(1);
    expect(pause[0]!.url).toContain(liveId);
  });
});

describe('safety controls: slabs', () => {
  test('with nothing working or held, cancel, flatten and revoke are disabled', async () => {
    await mountRoute('guard');
    expect(btn('guardCancel').disabled).toBe(true);
    expect(btn('flatten').disabled).toBe(true);
    expect(btn('liveRevoke').disabled).toBe(true);
    expect(btn('guardPause').disabled).toBe(false);
    expect(btn('guardPause').textContent).toBe('Pause all entries');
  });

  test('pause then resume all entries', async () => {
    const { mock } = await mountRoute('guard');
    await click(btn('guardPause'));
    await settled(mock);
    expect(toastText()).toBe('New entries paused. Open positions keep their protection.');
    expect(btn('guardPause').textContent).toBe('Resume entries');
    expect(btn('guardPause').className).toBe('btn primary');
    await click(btn('guardPause'));
    await settled(mock);
    expect(toastText()).toBe('Entries resumed');
    expect(btn('guardPause').textContent).toBe('Pause all entries');
  });

  test('a held position opens the flatten review and flatten sends the plan digest', async () => {
    const { mock } = await mountRoute('guard', {}, (m) => {
      m.approveSeed();
      m.advance(14);
    });
    expect(btn('flatten').disabled).toBe(false);
    await click(btn('flatten'));
    await settled(mock);
    await settled(mock);
    expect($('#dialogTitle').textContent).toBe('Flatten KITE position');
    expect($('#dialogBody').textContent).toContain('Sell every held share at market on the next candle.');
    await click($('#dialogBody [data-do=flattenGo]'));
    await settled(mock);
    const sent = mock.calls.filter((c) => c.operation === 'executeFlatten');
    expect(sent).toHaveLength(1);
    expect((sent[0]!.body as { plan_digest: string }).plan_digest).toBeTruthy();
  });

  test('a working order can be cancelled', async () => {
    const { mock } = await mountRoute('guard', {}, (m) => {
      const w = m.world!;
      w.approve(w.runsOf('paper').find((r: any) => r.id === 'R-1042')!);
    });
    expect($('#main').textContent).toBeTruthy();
    const b = btn('guardCancel');
    expect(b.disabled).toBe(false);
    await click(b);
    await settled(mock);
    // R-H 4: the server admits the cancel (cancel_pending); the toast says requested, with the returned count
    expect(toastText()).toBe('Cancel requested for 1 working order.');
  });

  test('R-H 5: a partly filled entry with shares still working can be cancelled', async () => {
    const { mock } = await mountRoute('guard', {}, (m) => {
      m.approveSeed();
      m.advance(12);
      m.override('listOrders', (j: any) => ({
        ...j,
        items: j.items.map((i: any) => ({ ...i, orders: i.orders.map((o: any) => ({ ...o, cancelable: o.leaves_qty > 0 })) })),
      }));
    });
    await settled(mock);
    const row = mock.calls.filter((c) => c.operation === 'listOrders').length;
    expect(row).toBeGreaterThan(0);
    expect(btn('guardCancel').disabled).toBe(false);
  });

  test('Pause all entries stays usable when the order journal cannot be read (a risk-reducing action)', async () => {
    const { mock } = await mountRoute('guard', {}, (m) => {
      for (let i = 0; i < 10; i++) m.failNext('listOrders', 503, 'UNAVAILABLE', 'Broker read failed.');
    });
    expect(btn('guardPause').disabled).toBe(false);
    expect(btn('guardPause').textContent).toBe('Pause all entries');
    await click(btn('guardPause'));
    await settled(mock);
    expect(mock.calls.filter((c) => c.operation === 'pauseAccount')).toHaveLength(1);
  });

  test('a server refusal is shown as the toast', async () => {
    const { mock } = await mountRoute('guard');
    mock.failNext('pauseAccount', 409, 'CONFLICT', 'The account is busy.');
    await click(btn('guardPause'));
    await settled(mock);
    expect(toastText()).toBe('The account is busy.');
  });
});

describe('safety controls: automatic guards', () => {
  const sw = (arg: string) => $<HTMLButtonElement>(`#main [data-do=liveAuto][data-arg=${arg}]`);

  test('five switches, toggling one saves all five', async () => {
    const { mock } = await mountRoute('guard');
    expect(document.querySelectorAll('#main [role=switch]')).toHaveLength(5);
    expect(sw('dayloss').getAttribute('aria-checked')).toBe('true');
    await click(sw('dayloss'));
    await settled(mock);
    const puts = guardsOf(mock);
    expect(puts).toHaveLength(1);
    expect(puts[0]!.body).toEqual({ daily_loss: false, stale_data: true, agent_timeout: true, uncovered: true, authority_expiry: true });
    expect(sw('dayloss').getAttribute('aria-checked')).toBe('false');
  });

  test('a 422 is shown as a toast and the switch stays as the server has it', async () => {
    const { mock } = await mountRoute('guard');
    mock.failNext('putAccountGuards', 422, 'VALIDATION', 'This guard cannot be switched off in the live book.');
    await click(sw('stale'));
    await settled(mock);
    expect(toastText()).toBe('This guard cannot be switched off in the live book.');
    expect(sw('stale').getAttribute('aria-checked')).toBe('true');
  });
});

describe('safety controls: revoke', () => {
  test('revoke and lock is enabled once live is unlocked and calls revoke', async () => {
    const { mock } = await mountRoute('guard', {}, (m) => {
      const w = m.world!;
      w.live.unlocked = true;
    });
    expect(btn('liveRevoke').disabled).toBe(false);
    await click(btn('liveRevoke'));
    await settled(mock);
    expect(mock.calls.filter((c) => c.operation === 'revokeLiveAccess')).toHaveLength(1);
    expect(toastText()).toBe('Live authority revoked. The live book is locked.');
    expect(btn('liveRevoke').disabled).toBe(true);
  });

  test('in the live book, revoking shows the locked banner without a reload', async () => {
    const { mock } = await mountRoute('guard', { env: 'live' }, (m) => {
      m.approveSeed();
      m.advance(23); // one closed paper trade: the paper-proof step
      const w = m.world!;
      Object.assign(w.live, { broker: { broker: 'Alpaca', alias: 'Main live account', ref: 'vault:broker/main' }, limitsSaved: true, authority: 'review', unlocked: true });
    });
    const banner = () => document.querySelector('#main .attn-item');
    // live access is ready: no banner, the book is open
    expect(banner()?.textContent ?? '').not.toContain('Live trading is locked');
    await click(btn('liveRevoke'));
    await settled(mock);
    expect(banner()?.textContent ?? '').toContain('Live trading is locked');
  });
});
