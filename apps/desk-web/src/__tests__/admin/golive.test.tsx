// @vitest-environment jsdom
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, test } from 'vitest';
import { $, act, change, click, mainHtml, mountRoute, reference, sameMarkup, settled, submit, text, toastText } from './helpers';

const vectors = JSON.parse(readFileSync(resolve(__dirname, '../../../../../contracts/test-vectors/live-access.json'), 'utf8')) as {
  messages: Record<string, string>;
};

const fill = async (selector: string, value: string) => change($(selector), value);
const saveBroker = async (mock: Parameters<typeof settled>[0], broker = 'Alpaca') => {
  await change($('#liveBrokerForm [name=broker]'), broker);
  await fill('#liveBrokerForm [name=alias]', 'Main');
  await fill('#liveBrokerForm [name=ref]', 'vault:broker/main');
  await submit($('#liveBrokerForm'));
  await settled(mock);
};

describe('live access: markup', () => {
  test.each(['light', 'dark'] as const)('first step current, the rest locked (%s)', async (theme) => {
    const ref = await reference('golive', { theme });
    await mountRoute('golive', { theme });
    sameMarkup(mainHtml(), ref.main());
  });

  test('paper proof is the current step once the broker is saved', async () => {
    const ref = await reference('golive', {}, (s) => Object.assign(s.live, { broker: 'Alpaca', alias: 'Main', ref: 'vault:broker/main' }));
    const { mock } = await mountRoute('golive');
    await saveBroker(mock);
    expect(text()).toContain('Alpaca · Main · vault:broker/main');
    sameMarkup(mainHtml(), ref.main());
  });
});

const closedProof = (s: any) => Object.assign(s.runs[0], { status: 'Closed', answer: 'approve' });
const STEP = { limitsCurrent: (s: any) => (closedProof(s), Object.assign(s.live, { broker: 'Alpaca', alias: 'Main', ref: 'vault:broker/main' })) };

describe('live access: states against the reference', () => {
  test('limits is the current step once broker and proof are done', async () => {
    const ref = await reference('golive', {}, STEP.limitsCurrent);
    const { mock } = await mountRoute('golive', {}, (m) => m.finishRun('Closed'));
    await saveBroker(mock);
    sameMarkup(mainHtml(), ref.main());
  });

  test('the unlock step is current after limits and authority are saved', async () => {
    const live = (s: any) => {
      STEP.limitsCurrent(s);
      Object.assign(s.live, { limitsOk: true, authority: 'Review every proposal', expiry: 'At the end of this session' });
    };
    const ref = await reference('golive', {}, live);
    const { mock } = await mountRoute('golive', {}, (m) => m.finishRun('Closed'));
    await saveBroker(mock);
    await submit($('#liveLimitsForm'));
    await settled(mock);
    await submit($('#liveAuthForm'));
    await settled(mock);
    sameMarkup(mainHtml(), ref.main());
  });

  test('unlocked: every step done, Switch to Live in the head, Edit on the editable steps', async () => {
    const live = (s: any) => {
      STEP.limitsCurrent(s);
      Object.assign(s.live, { limitsOk: true, authority: 'Review every proposal', expiry: 'At the end of this session', armed: true });
    };
    const ref = await reference('golive', {}, live);
    const { mock } = await mountRoute('golive', {}, (m) => m.finishRun('Closed'));
    await saveBroker(mock);
    await submit($('#liveLimitsForm'));
    await settled(mock);
    await submit($('#liveAuthForm'));
    await settled(mock);
    await fill('#armText', 'GO LIVE');
    await click($('#armBtn'));
    await settled(mock);
    sameMarkup(mainHtml(), ref.main());
    // Edit opens the limits form (reference: act('liveEdit','2'))
    await ref.act('liveEdit', '2');
    await click(document.querySelector('[data-do=liveEdit][data-arg="2"]')!);
    sameMarkup(mainHtml(), ref.main());
  });

  test.each(['light', 'dark'] as const)('the live book shows the same page (%s)', async (theme) => {
    const ref = await reference('golive', { theme, env: 'live' });
    await mountRoute('golive', { theme, env: 'live' });
    sameMarkup(mainHtml(), ref.main());
  });
});

describe('live access: flow', () => {
  test('typing go live, then replacing it with GO LIVE on the same field enables the button; a refusal leaves it usable', async () => {
    const { mock } = await mountRoute('golive', {}, (m) => m.finishRun('Closed'));
    await saveBroker(mock);
    await submit($('#liveLimitsForm'));
    await settled(mock);
    await submit($('#liveAuthForm'));
    await settled(mock);
    const arm = $<HTMLButtonElement>('#armBtn');
    await fill('#armText', 'go live');
    expect(arm.disabled).toBe(true);
    await fill('#armText', 'GO LIVE');
    expect(arm.disabled).toBe(false);
    // a refused unlock must not leave the button busy: the same phrase can be sent again
    mock.failNext('unlockLiveAccess', 403, 'LIVE_DISABLED', 'Live trading is locked.');
    await click(arm);
    await settled(mock);
    expect($<HTMLInputElement>('#armText').value).toBe('GO LIVE');
    expect($<HTMLButtonElement>('#armBtn').disabled).toBe(false);
    await fill('#armText', 'go live');
    expect($<HTMLButtonElement>('#armBtn').disabled).toBe(true);
    await fill('#armText', 'GO LIVE');
    expect($<HTMLButtonElement>('#armBtn').disabled).toBe(false);
  });

  test('five steps, then GO LIVE unlocks and the page head offers Switch to Live', async () => {
    const { mock } = await mountRoute('golive', {}, (m) => m.finishRun('Closed'));
    await saveBroker(mock);
    expect(toastText()).toBe('Saved');
    // paper proof is done by the finished run: limits is the current step
    await submit($('#liveLimitsForm'));
    await settled(mock);
    await submit($('#liveAuthForm'));
    await settled(mock);
    const arm = $<HTMLButtonElement>('#armBtn');
    expect(arm.disabled).toBe(true);
    expect(document.querySelector('[data-do=env][data-arg=live].primary')).toBeNull();
    await fill('#armText', 'go lives');
    expect(arm.disabled).toBe(true);
    // deviation: golive-exact-phrase
    // R-H 8: only the exact phrase enables the button, and it is sent as typed (no upper-casing, no trimming)
    await fill('#armText', 'go live');
    expect(arm.disabled).toBe(true);
    await fill('#armText', ' GO LIVE');
    expect(arm.disabled).toBe(true);
    await fill('#armText', 'GO LIVE');
    expect(arm.disabled).toBe(false);
    await click(arm);
    await settled(mock);
    expect(mock.calls.filter((c) => c.operation === 'unlockLiveAccess')).toHaveLength(1);
    expect(mock.calls.find((c) => c.operation === 'unlockLiveAccess')!.body).toEqual({ confirm: 'GO LIVE' });
    expect(toastText()).toBe('Live trading unlocked. Use the Paper / Live switch at the top.');
    expect(text()).toContain('Live trading is unlocked. Revoke any time from Safety controls.');
    expect($('#main [data-do=env][data-arg=live]').textContent).toBe('Switch to Live');
  });

  test('a step with saved values shows Edit and reopens its form', async () => {
    const { mock } = await mountRoute('golive', {}, (m) => m.finishRun('Closed'));
    await saveBroker(mock);
    await submit($('#liveLimitsForm'));
    await settled(mock);
    const edit = document.querySelector<HTMLElement>('[data-do=liveEdit][data-arg="2"]')!;
    expect(edit).toBeTruthy();
    await click(edit);
    expect($('#liveLimitsForm')).toBeTruthy();
  });

  test('limits that break the cross-field rule show the server message', async () => {
    const { mock } = await mountRoute('golive', {}, (m) => m.finishRun('Closed'));
    await saveBroker(mock);
    await fill('#liveLimitsForm [name=loss]', '90.00');
    await fill('#liveLimitsForm [name=stress]', '50.00');
    await submit($('#liveLimitsForm'));
    await settled(mock);
    expect(toastText()).toBe('Planned loss must fit the gap and daily limits, and the gap limit must fit the allocation.');
    expect($('#liveLimitsForm')).toBeTruthy();
  });
});

const unlockAll = async (mock: Awaited<ReturnType<typeof mountRoute>>['mock'], broker = 'Alpaca') => {
  await saveBroker(mock, broker);
  await submit($('#liveLimitsForm'));
  await settled(mock);
  await submit($('#liveAuthForm'));
  await settled(mock);
};

describe('live access: server reasons', () => {
  test('operator flag off shows the server reason and a save is refused', async () => {
    const { mock } = await mountRoute('golive', { operatorEnabled: false });
    expect(document.querySelector('#main .notice.warn')?.textContent).toBe(vectors.messages.operator_disabled);
    await saveBroker(mock);
    expect(toastText()).toBe(vectors.messages.operator_disabled);
  });

  const reopen = async (mock: Awaited<ReturnType<typeof mountRoute>>['mock']) => {
    await act(async () => {
      history.replaceState(null, '', '/#settings');
      window.dispatchEvent(new HashChangeEvent('hashchange'));
    });
    await act(async () => {
      history.replaceState(null, '', '/#golive');
      window.dispatchEvent(new HashChangeEvent('hashchange'));
    });
    await settled(mock);
  };
  const notice = () => document.querySelector('#main .notice.warn')?.textContent;

  test('the ordinary locked state shows no extra notice', async () => {
    const { mock } = await mountRoute('golive', {}, (m) => m.finishRun('Closed'));
    await unlockAll(mock);
    expect(mock.world!.liveStateView().blocked_reason).toBeTruthy();
    expect(notice()).toBeUndefined();
  });

  test('an unlock whose authority has expired shows the server reason', async () => {
    const { mock } = await mountRoute('golive', {}, (m) => m.finishRun('Closed'));
    await unlockAll(mock);
    await fill('#armText', 'GO LIVE');
    await click($('#armBtn'));
    await settled(mock);
    mock.world!.live.expiresAt = '2000-01-01T00:00:00Z';
    await reopen(mock);
    const reason = mock.world!.liveStateView().blocked_reason;
    expect(reason).toMatch(/expired/i);
    expect(notice()).toBe(reason);
  });

  test('an unlock on a broker that is not Alpaca live shows the server reason', async () => {
    const { mock } = await mountRoute('golive', {}, (m) => m.finishRun('Closed'));
    await unlockAll(mock, 'Robinhood MCP');
    mock.world!.live.unlocked = true;
    await reopen(mock);
    const reason = mock.world!.liveStateView().blocked_reason;
    expect(reason).toMatch(/Robinhood/);
    expect(notice()).toBe(reason);
  });
});

describe('live access: the vectors texts', () => {
  test('the operator-flag refusal reads as the vector says', async () => {
    const { mock } = await mountRoute('golive', { operatorEnabled: false });
    expect(document.querySelector('#main .notice.warn')?.textContent).toBe(vectors.messages.operator_disabled);
    expect(mock.world!.liveStateView().blocked_reason).toBe(vectors.messages.operator_disabled);
  });
});
