// @vitest-environment jsdom
import { describe, expect, test } from 'vitest';
import { $, change, click, mainHtml, mountRoute, norm, reference, sameMarkup, settled } from './helpers';


const themes = ['light', 'dark'] as const;

describe('models states', () => {
  test.each(themes)('a staged preset renders like the reference (%s)', async (theme) => {
    for (const [arg, key] of [['frugal', 'frugal'], ['deep', 'deep']] as const) {
      const ref = await reference('models', { theme });
      await ref.act('routePreset', arg);
      const { mock, view } = await mountRoute('models', { theme });
      await click($(`[data-do="routePreset"][data-arg="${key}"]`));
      await settled(mock);
      sameMarkup(mainHtml(), ref.main());
      view.unmount();
    }
  });

  test.each(themes)('an untested provider is marked in its group label (%s)', async (theme) => {
    const ref = await reference('models', { theme }, (s) => (s.providers[1].verified = false));
    const { mock } = await mountRoute('models', { theme }, (m) => (m.world!.providers[1].verified = false));
    await settled(mock);
    sameMarkup(mainHtml(), ref.main());
  });

  test('a reasoning choice renders like the reference', async () => {
    const ref = await reference('models');
    await ref.act('routeReason', '0|high');
    const { mock } = await mountRoute('models');
    await click($('[data-do="routeReason"][data-arg="0|high"]'));
    await settled(mock);
    sameMarkup(mainHtml(), ref.main());
  });
});

describe('studio states', () => {
  const patchDay = (s: any) => s.profiles.forEach((p: any) => (p.day = '3.00'));
  test.each([...Array(9).keys()])('role %i renders like the reference', async (i) => {
    const ref = await reference('studio', {}, patchDay);
    await ref.act('editRole', String(i));
    const { mock } = await mountRoute('studio');
    await click($(`[data-do="editRole"][data-arg="${i}"]`));
    await settled(mock);
    sameMarkup(mainHtml(), ref.main());
  });
});

describe('providers states', () => {
  test('a session provider shows whether its key is loaded', async () => {
    const ref = await reference('providers', {}, (s) => (s.providers[0].credential = 'session'));
    const { mock } = await mountRoute('providers', {}, (m) => {
      Object.assign(m.world!.providers[0], { credential: 'session', credential_label: 'Re-enter session key' });
    });
    await settled(mock);
    sameMarkup(mainHtml(), ref.main());
  });

  test('a checked provider reads Fixture verified', async () => {
    const ref = await reference('providers', {}, (s) => (s.providers[2].verified = false));
    await ref.act('probe', 'p2');
    const { mock } = await mountRoute('providers', {}, (m) => (m.world!.providers[2].verified = false));
    await click($('[data-do="probe"][data-arg="00000000-0000-4000-8000-000000007002"]'));
    await settled(mock);
    sameMarkup(mainHtml(), ref.main());
  });
});

describe('lab states', () => {
  test('a finished comparison fills the table like the reference', async () => {
    const ref = await reference('lab', {}, (s) => s.evaluations.push({ dataset: 'Wide-spread session', capital: 2050 }));
    const { mock } = await mountRoute('lab');
    await change($('#evalForm [name="dataset"]'), 'Wide-spread session');
    await click($('#evalForm button'));
    await settled(mock);
    sameMarkup(mainHtml().replace(/<div class="field">.*$/, ''), ref.main().replace(/<div class="field">.*$/, ''));
  });
});

describe('brokers states', () => {
  test('a saved draft turns the tile to Draft configured', async () => {
    const ref = await reference('brokers', {}, (s) => (s.brokerConfigs.Alpaca = { environment: 'Paper', alias: 'a', ref: 'vault:broker/', endpoint: 'https://paper-api.alpaca.markets' }));
    const { mock } = await mountRoute('brokers');
    await click($('[data-do="broker"][data-arg="Alpaca"]'));
    await change($('#brokerForm [name="alias"]'), 'a');
    await click($('#brokerForm button[type="submit"]'));
    await settled(mock);
    sameMarkup(mainHtml(), ref.main());
  });
});

describe('the live book', () => {
  const patchDay = (s: any) => s.profiles.forEach((p: any) => (p.day = '3.00'));
  test.each(['models', 'studio', 'strategies', 'lab', 'providers', 'brokers'] as const)('%s renders like the reference in the live book', async (route) => {
    for (const theme of themes) {
      const ref = await reference(route, { theme, env: 'live' }, patchDay);
      const { mock, view } = await mountRoute(route, { theme, env: 'live' });
      await settled(mock);
      sameMarkup(mainHtml(), ref.main());
      view.unmount();
    }
  });
});

/** Change a field of the reference page the way a user does (the mock listens to bubbling `change`). */
const refChange = (page: Awaited<ReturnType<typeof reference>>, selector: string, value: string) => {
  const el = page.document.querySelector<HTMLInputElement | HTMLSelectElement>(selector)!;
  el.value = value;
  el.dispatchEvent(new page.dom.window.Event('change', { bubbles: true }));
};

describe('forms that react to a change', () => {
  const dialogHtml = () => $('#dialogBody').innerHTML;

  test.each(['session', 'vault', 'none', 'fixture'])('provider form with credential method %s', async (method) => {
    const ref = await reference('providers');
    await ref.act('provider', '');
    refChange(ref, '#providerForm [name="method"]', method);
    const { mock } = await mountRoute('providers');
    await click($('[data-do="provider"][data-arg=""]'));
    await change($('#providerForm [name="method"]'), method);
    await settled(mock);
    sameMarkup(dialogHtml(), ref.dialog().html);
  });

  test('editing a vault provider keeps its secret reference', async () => {
    const ref = await reference('providers', {}, (s) => (s.providers[0].credential = 'vault:team/openai'));
    await ref.act('provider', 'p0');
    const { mock } = await mountRoute('providers', {}, (m) =>
      Object.assign(m.world!.providers[0], { credential: 'vault:team/openai', credential_label: 'Vault reference' }),
    );
    await click(document.querySelectorAll('[data-do="provider"]:not([data-arg=""])')[0]!);
    await settled(mock);
    sameMarkup(dialogHtml(), ref.dialog().html);
  });

  const custom = {
    id: 'p6', name: 'Custom fixture', type: 'Custom', endpoint: 'https://example.invalid/v1', models: ['custom-model-demo'], credential: 'fixture', verified: true,
  };
  const patchDay = (s: any) => {
    s.profiles.forEach((p: any) => (p.day = '3.00'));
    s.providers.push(custom);
  };
  test.each([['OpenAI fixture'], ['Google fixture'], ['Ollama fixture'], ['Custom fixture']])('Studio after switching the provider to %s', async (name) => {
    const ref = await reference('studio', {}, patchDay);
    const target = [...ref.document.querySelectorAll<HTMLOptionElement>('#profileForm [name="provider"] option')].find((o) => o.textContent === name)!;
    refChange(ref, '#profileForm [name="provider"]', target.value);
    const { mock } = await mountRoute('studio', {}, (m) =>
      m.world!.providers.push({ ...custom, id: '00000000-0000-4000-8000-000000007006', credential_label: 'Built-in fixture', assigned_roles: 0 }),
    );
    await settled(mock);
    const option = [...document.querySelectorAll<HTMLOptionElement>('#profileForm [name="provider"] option')].find((o) => o.textContent === name)!;
    await change($('#profileForm [name="provider"]'), option.value);
    await settled(mock);
    // the reference rewrites the lists in place; compare what the user sees in the swapped fields
    const view = (root: ParentNode) => ({
      models: [...root.querySelectorAll('#profileForm [name="model"] option')].map((o) => o.textContent),
      reason: norm(root.querySelector('#reasonFields label')!.outerHTML.replace(/\s*selected=""/g, '')),
      fallback: [...root.querySelectorAll('#profileForm [name="fallback"] option')].map((o) => [o.getAttribute('value'), o.textContent]),
    });
    const normaliseIds = (v: unknown) => JSON.parse(JSON.stringify(v).replace(/00000000-0000-4000-8000-0000000070(\d\d)/g, (_, n) => 'p' + Number(n)));
    expect(normaliseIds(view(document))).toEqual(view(ref.document));
  });
});
