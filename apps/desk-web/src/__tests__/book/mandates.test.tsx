// @vitest-environment jsdom
import { describe, expect, test } from 'vitest';
import { $, screenOf, act, change, click, dialogHtml, dialogTitle, mainHtml, mountRoute, reference, sameMarkup, settled, submit, text, toastText } from './helpers';

const wait = () => act(async () => void (await new Promise((d) => setTimeout(d, 20))));
/** Ids differ by nature (the reference has "m1"); markup is otherwise identical. */
const noIds = (html: string) => html.replace(/(data-arg|data-id)="[0-9a-f-]{36}"/g, '$1="*"');
// deviations: ids; amounts keep the server's two decimals ("2050.00", the mock prints "2050")
const refNoIds = (html: string) =>
  html
    .replace(/(data-arg|data-id)="(m1|lm1)"/g, '$1="*"')
    .replace(/(type="number" value=")(\d+)(")/g, '$1$2.00$3')
    .replace('Example: 40 shares gapping to $48.90 lose $46.60.', 'Largest loss you accept if a gap fills through the stop.');
const same = (app: string, ref: string) => sameMarkup(noIds(app), refNoIds(ref));

describe('mandates: markup', () => {
  test.each(['light', 'dark'] as const)('one active mandate (%s)', async (theme) => {
    const ref = await reference('mandates', { theme });
    await mountRoute('mandates', { theme });
    same(mainHtml(), screenOf(ref.main()));
  });

  test('a paused mandate', async () => {
    const ref = await reference('mandates', {}, (s) => (s.mandates[0].paused = true));
    await mountRoute('mandates', {}, (m) => void (m.world!.mandates.find((x) => x.env === 'paper')!.paused = true));
    same(mainHtml(), screenOf(ref.main()));
  });

  test('the live book shows its own mandate with the Live pill', async () => {
    const ref = await reference('mandates', { env: 'live' });
    await mountRoute('mandates', { env: 'live' });
    same(mainHtml(), screenOf(ref.main()));
  });
});

describe('mandates: form', () => {
  test('create form markup', async () => {
    const ref = await reference('mandates');
    await mountRoute('mandates');
    await click($('[data-do=mandate]'));
    await ref.act('mandate', '');
    expect(dialogTitle()).toBe('Create mandate');
    same(dialogHtml(), ref.dialog().html);
  });

  test('Ennead_10 authority: Automatic execution first and the default of a new mandate, with the new help text', async () => {
    await mountRoute('mandates');
    await click($('[data-do=mandate][data-arg=""]'));
    const sel = $<HTMLSelectElement>('#mandateForm [name=authority]');
    expect([...sel.options].map((o) => o.textContent)).toEqual(['Automatic execution', 'Review every proposal', 'Research only']);
    expect(sel.value).toBe('Automatic execution');
    expect($('#mandateForm fieldset:last-of-type small').textContent).toBe(
      'Automatic execution lets the crew trade on its own inside these limits. Review every proposal asks you before any order is sent.',
    );
  });

  // deviation: form-new-mandate-authority-live
  test('a new mandate in the live book keeps Review every proposal as its default', async () => {
    await mountRoute('mandates', { env: 'live' });
    await click($('[data-do=mandate][data-arg=""]'));
    expect($<HTMLSelectElement>('#mandateForm [name=authority]').value).toBe('Review every proposal');
  });

  test('edit form markup', async () => {
    const ref = await reference('mandates');
    await mountRoute('mandates');
    await click(document.querySelectorAll('[data-do=mandate]')[1]!);
    await ref.act('mandate', 'm1');
    expect(dialogTitle()).toBe('Edit mandate');
    same(dialogHtml(), ref.dialog().html);
  });

  test('creating a mandate saves, activates and adds a tile', async () => {
    const { mock } = await mountRoute('mandates');
    await click($('[data-do=mandate][data-arg=""]'));
    await change($('#mandateForm [name=name]'), 'Range book');
    await change($('#mandateForm [name=capital]'), '1000');
    await change($('#mandateForm [name=loss]'), '10');
    await change($('#mandateForm [name=stress]'), '30');
    await change($('#mandateForm [name=dayLoss]'), '50');
    await change($('#mandateForm [name=budget]'), '2.5');
    await change($('#mandateForm [name=strategy]'), 'Range breakout');
    await change($('#mandateForm [name=authority]'), 'Research only');
    await submit($('#mandateForm'));
    await settled(mock);
    await wait();
    const create = mock.calls.find((c) => c.operation === 'createMandate')!;
    expect(create.body).toMatchObject({
      name: 'Range book', capital: '1000.00', planned_loss: '10.00', stress_limit: '30.00', daily_loss: '50.00',
      daily_model_budget: '2.50', strategy: 'Range breakout', authority: 'research_only',
    });
    expect(mock.calls.some((c) => c.operation === 'activateMandate')).toBe(true);
    expect(document.querySelector('#dialog')?.hasAttribute('open')).toBe(false);
    expect(text()).toContain('Range book');
    expect(text()).toContain('Range breakout · Research only');
  });

  test('editing sends the revision and updates the tile', async () => {
    const { mock } = await mountRoute('mandates');
    await click(document.querySelectorAll('[data-do=mandate]')[1]!);
    await change($('#mandateForm [name=capital]'), '2100');
    await submit($('#mandateForm'));
    await settled(mock);
    await wait();
    const patch = mock.calls.find((c) => c.operation === 'patchMandate')!;
    expect(patch.headers['if-match']).toBe('"1"');
    expect(patch.body).toMatchObject({ capital: '2100.00' });
    expect(text()).toContain('$2,100.00');
  });

  test('the server 422 message is the toast and the form stays open', async () => {
    const { mock } = await mountRoute('mandates');
    await click($('[data-do=mandate][data-arg=""]'));
    await change($('#mandateForm [name=name]'), 'Too big');
    await change($('#mandateForm [name=loss]'), '90');
    await change($('#mandateForm [name=stress]'), '55');
    await submit($('#mandateForm'));
    await settled(mock);
    await wait();
    expect(toastText()).toBe('Check the limits: planned loss must fit the stress and daily ceilings, and stress must fit capital.');
    expect(document.querySelector('#mandateForm')).not.toBeNull();
    expect(mock.calls.some((c) => c.operation === 'activateMandate')).toBe(false);
  });
});

describe('mandates: activation', () => {
  test('a refused activation leaves a visible draft and shows the server message', async () => {
    const { mock } = await mountRoute('mandates');
    mock.failNext('activateMandate', 409, 'CONFLICT', 'Activation was refused.');
    await click($('[data-do=mandate][data-arg=""]'));
    await change($('#mandateForm [name=name]'), 'Momentum');
    await submit($('#mandateForm'));
    await settled(mock);
    await wait();
    expect(toastText()).toBe('Activation was refused.');
    expect([...document.querySelectorAll('.tiles section')].at(-1)!.querySelector('.pill')!.textContent).toBe('Draft');
  });
});

describe('mandates: pause', () => {
  test('pause then resume, with the mock toasts', async () => {
    const { mock } = await mountRoute('mandates');
    await click($('[data-do=pause]'));
    await settled(mock);
    await wait();
    expect(toastText()).toBe('New entries paused. Open positions keep their protection.');
    expect($('[data-do=pause]').textContent).toBe('Resume entries');
    expect(text()).toContain('Paused');
    await click($('[data-do=pause]'));
    await settled(mock);
    await wait();
    expect(toastText()).toBe('Entries resumed');
    expect($('[data-do=pause]').textContent).toBe('Pause new entries');
  });
});
