// @vitest-environment jsdom
import { describe, expect, test } from 'vitest';
import { $, screenOf, act, click, dialogHtml, dialogTitle, driveTo, mainHtml, mountRoute, reference, sameMarkup, settled } from './helpers';

describe('orders: markup', () => {
  test.each(['light', 'dark'] as const)('empty journal (%s)', async (theme) => {
    const ref = await reference('orders', { theme });
    await mountRoute('orders', { theme });
    sameMarkup(mainHtml(), screenOf(ref.main()));
  });

  test.each(['Accepted', 'Partial fill', 'Open', 'Exiting', 'Closed'] as const)('journal row in state %s', async (status) => {
    const ref = await reference('orders', {}, (s) => Object.assign(s.runs[0], { status, answer: 'approve' }));
    await mountRoute('orders', {}, driveTo(status));
    sameMarkup(mainHtml(), screenOf(ref.main()));
  });
});

describe('orders: live book and partial fill', () => {
  test('the live book says live and has no orders', async () => {
    const ref = await reference('orders', { env: 'live' });
    await mountRoute('orders', { env: 'live' });
    sameMarkup(mainHtml(), screenOf(ref.main()));
    expect(mainHtml()).toContain('No live orders yet.');
  });

  test('the partial-fill notice carries held and protected shares from the server', async () => {
    await mountRoute('orders', {}, driveTo('Partial fill'));
    const notice = $('#main .notice.warn').textContent!;
    expect(notice).toBe('Partial fill · 16 shares held, 0 confirmed protected. The protective stop is awaiting broker confirmation.');
  });
});

describe('orders: actions', () => {
  test('Inspect on chart selects the run and opens the Agent Room', async () => {
    await mountRoute('orders', {}, driveTo('Open'));
    await click($('[data-do=openRun][data-arg=R-1042]'));
    expect(location.hash).toBe('#room');
  });

  test.each(['Partial fill', 'Open'] as const)('Flatten review matches the reference (%s)', async (status) => {
    const ref = await reference('orders', {}, (s) => Object.assign(s.runs[0], { status, answer: 'approve' }));
    await mountRoute('orders', {}, driveTo(status));
    await click($('[data-do=flatten][data-arg=R-1042]'));
    await act(async () => void (await new Promise((d) => setTimeout(d, 30))));
    await ref.act('flatten', 'R-1042');
    expect(dialogTitle()).toBe(ref.dialog().title);
    // deviation: the session row reads FlattenPlan.market_session ("Regular · open" from the mock server)
    sameMarkup(dialogHtml(), ref.dialog().html, [['Synthetic session', 'Regular · open']]);
  });

  test('Flatten now sends the plan digest, announces, and shows the closed receipt', async () => {
    const { mock } = await mountRoute('orders', {}, driveTo('Open'));
    await click($('[data-do=flatten][data-arg=R-1042]'));
    await act(async () => void (await new Promise((d) => setTimeout(d, 30))));
    await click($('[data-do=flattenGo]'));
    await settled(mock);
    await act(async () => void (await new Promise((d) => setTimeout(d, 60))));
    const exec = mock.calls.find((c) => c.operation === 'executeFlatten')!;
    expect((exec.body as { plan_digest: string }).plan_digest).toMatch(/^sha256:|^[0-9a-f]/);
    expect(dialogTitle()).toBe('R-1042 · Closed');
    expect($('#dialogBody').textContent).toContain('Broker cash change');
  });

  test('Keep position closes the review without a request', async () => {
    const { mock } = await mountRoute('orders', {}, driveTo('Open'));
    await click($('[data-do=flatten][data-arg=R-1042]'));
    await act(async () => void (await new Promise((d) => setTimeout(d, 30))));
    await click($('#dialogBody [data-do=close]'));
    expect(mock.calls.some((c) => c.operation === 'executeFlatten')).toBe(false);
    expect(document.querySelector('#dialog')?.hasAttribute('open')).toBe(false);
  });

  test('a server refusal is shown and nothing closes', async () => {
    const { mock } = await mountRoute('orders', {}, driveTo('Open'));
    await click($('[data-do=flatten][data-arg=R-1042]'));
    await act(async () => void (await new Promise((d) => setTimeout(d, 30))));
    mock.failNext('executeFlatten', 409, 'CONFLICT', 'Nothing to flatten.');
    await click($('[data-do=flattenGo]'));
    await act(async () => void (await new Promise((d) => setTimeout(d, 30))));
    expect($('#toast').textContent).toBe('Nothing to flatten.');
    expect(document.querySelector('#dialog')?.hasAttribute('open')).toBe(true);
  });
});
