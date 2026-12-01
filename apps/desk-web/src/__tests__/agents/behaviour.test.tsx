// @vitest-environment jsdom
import { describe, expect, test } from 'vitest';
import { waitFor } from '@testing-library/react';
import { $, act, change, click, fireEvent, mountRoute, settled } from './helpers';


const toastText = () => ($('#toast').hidden ? '' : $('#toast').textContent);
const all = (selector: string) => [...document.querySelectorAll<HTMLElement>(selector)];
const byText = (text: string, root: ParentNode = document) => {
  const found = [...root.querySelectorAll<HTMLElement>('button,a')].find((b) => b.textContent === text);
  if (!found) throw new Error('no button ' + text);
  return found;
};
const sumbar = () => $('.sumbar').textContent;
const submitForm = async (mock: Awaited<ReturnType<typeof mountRoute>>['mock'], form: string, submitter?: string) => {
  await act(async () => {
    const f = $(form) as HTMLFormElement;
    // clicking the submit button sets the submitter, as a user does
    if (submitter) f.querySelector<HTMLButtonElement>(`[value="${submitter}"]`)!.click();
    else fireEvent.submit(f);
  });
  await settled(mock);
};

describe('models', () => {
  test('a preset stages through the server, discard clears it, publish is atomic', async () => {
    // generous waits: this test makes several server round trips and flaked at the default 1 s under load
    const SLOW = { timeout: 10_000 };
    const { mock } = await mountRoute('models');
    const idle = () =>
      waitFor(async () => {
        await act(() => new Promise((done) => setTimeout(done, 5)));
        expect(mock.pending()).toBe(0);
        expect(document.body.textContent).not.toContain('Loading…');
      }, SLOW);
    await waitFor(() => expect(sumbar()).toContain('All agents published'), SLOW);
    await click($('[data-do="routePreset"][data-arg="frugal"]'));
    await idle();
    await waitFor(() => expect(mock.calls.some((c) => c.operation === 'stageModelRoutingPreset' && c.url.includes('/frugal/stage'))).toBe(true), SLOW);
    await waitFor(() => expect(toastText()).toBe('Frugal routing staged. Publish to use it on new runs.'), SLOW);
    await waitFor(() => expect(sumbar()).toMatch(/\d staged changes?/), SLOW);
    expect(all('.mcard.dirty').length).toBeGreaterThan(0);
    expect(all('.mcard.dirty .pill.vio').length).toBe(all('.mcard.dirty').length);

    await click(byText('Discard'));
    await idle();
    await waitFor(() => expect(toastText()).toBe('Staged changes discarded'), SLOW);
    await waitFor(() => expect(sumbar()).toContain('All agents published'), SLOW);
    expect(all('.mcard.dirty')).toHaveLength(0);

    await click($('[data-do="routePreset"][data-arg="deep"]'));
    await idle();
    await waitFor(() => expect(all('.mcard.dirty').length).toBeGreaterThan(0), SLOW);
    const staged = all('.mcard.dirty').length;
    await click(byText('Test & publish routing'));
    await idle();
    await waitFor(() => expect(mock.calls.filter((c) => c.operation === 'publishModelRouting')).toHaveLength(1), SLOW);
    await waitFor(() => expect(toastText()).toBe(`Fixture check passed. Routing published for ${staged} agent${staged > 1 ? 's' : ''}.`), SLOW);
    await waitFor(() => expect(sumbar()).toContain('All agents published'), SLOW);
  }, 60_000);

  test('changing a model stages it and keeps focus on that select', async () => {
    const { mock } = await mountRoute('models');
    const select = $<HTMLSelectElement>('#m-1');
    select.focus();
    const target = [...select.options].find((o) => o.value !== select.value)!.value;
    await change(select, target);
    await settled(mock);
    const saved = mock.calls.find((c) => c.operation === 'saveProfileDraft')!;
    expect((saved.body as { reason: string }).reason).toBe('default');
    expect($<HTMLSelectElement>('#m-1').value).toBe(target);
    expect($('#m-1').closest('.mcard')!.classList.contains('dirty')).toBe(true);
    expect(document.activeElement?.id).toBe('m-1');
  });

  test('the reasoning segmented control follows the provider and stages the choice', async () => {
    const { mock } = await mountRoute('models');
    // role 0 runs on OpenAI (effort), role 4 on Google (tokens: explanatory text instead of a control)
    const card = (i: number) => $(`#m-${i}`).closest('.mcard') as HTMLElement;
    expect(card(0).querySelectorAll('.seg button')).toHaveLength(4);
    expect(card(0).querySelector('.seg')!.getAttribute('aria-label')).toBe('Reasoning effort for Coordinator');
    await click(card(0).querySelector('[data-arg="0|high"]')!);
    await settled(mock);
    expect(card(0).querySelector('[data-arg="0|high"]')!.getAttribute('aria-pressed')).toBe('true');
    expect(card(0).querySelector('[data-arg="0|default"]')!.getAttribute('aria-pressed')).toBe('false');
    expect(card(0).classList.contains('dirty')).toBe(true);
    const tokens = [...document.querySelectorAll('.mcard')].find((c) => c.textContent?.includes('Thinking budget is set in Studio'));
    expect(tokens).toBeTruthy();
  });

  test('a failed bulk publish publishes nothing and says why', async () => {
    const { mock } = await mountRoute('models');
    await click($('[data-do="routePreset"][data-arg="frugal"]'));
    await settled(mock);
    mock.override('publishModelRouting', (r: any) => ({ ...r, published: [], failed: [{ role: 'coordinator', message: 'Coordinator: Check the provider connection first.' }] }));
    await click(byText('Test & publish routing'));
    await settled(mock);
    expect(toastText()).toBe('Coordinator: Check the provider connection first.');
  });

  test('Tune opens Agent Studio on that role', async () => {
    const { mock } = await mountRoute('models');
    await click($('[data-do="editRole"][data-arg="3"]'));
    await settled(mock);
    expect(location.hash).toBe('#studio');
    expect($('#main h1').textContent).toBe('Agent Studio');
    expect($('.rolepick[aria-current="true"]').textContent).toContain('Quant researcher');
  });
});

describe('studio', () => {
  test('provider change swaps the models, the reasoning field and the fallback list', async () => {
    const { mock } = await mountRoute('studio');
    const form = $('#profileForm');
    const field = (name: string) => form.querySelector<HTMLInputElement | HTMLSelectElement>(`[name="${name}"]`)!;
    const providerSelect = field('provider') as HTMLSelectElement;
    const names = [...providerSelect.options].map((o) => o.textContent);
    const google = [...providerSelect.options].find((o) => o.textContent === 'Google fixture')!;
    const openai = [...providerSelect.options].find((o) => o.textContent === 'OpenAI fixture')!;
    await change(providerSelect, google.value);
    await settled(mock);
    expect([...(field('model') as HTMLSelectElement).options].map((o) => o.value)).toEqual(['gemini-thinking-demo', 'gemini-flash-demo']);
    expect(form.querySelector('[name="reason"]')!.getAttribute('type')).toBe('number'); // thinking budget
    expect(form.querySelector('#reasonFields label span')!.textContent).toBe('Thinking budget · tokens');
    expect([...(field('fallback') as HTMLSelectElement).options].map((o) => o.textContent)).toEqual(['No fallback', ...names.filter((n) => n !== 'Google fixture')]);
    expect($('#profileState').textContent).toBe('Unsaved edits. Test this configuration before publishing.');
    await change(providerSelect, openai.value);
    await settled(mock);
    expect(form.querySelector('#reasonFields label span')!.textContent).toBe('Reasoning effort');
    expect([...(form.querySelector('[name="reason"]') as HTMLSelectElement).options].map((o) => o.value)).toEqual(['default', 'low', 'medium', 'high']);
  });

  test('save, test and publish go through the profile endpoints in order', async () => {
    const { mock } = await mountRoute('studio');
    await submitForm(mock, '#profileForm', 'publish');
    expect(toastText()).toBe('Test this draft with a verified provider before publishing.');
    expect(mock.calls.some((c) => c.operation === 'publishProfile')).toBe(false);

    // an unchanged form is no draft (the server drops it); edit the instructions first
    const prompt = $<HTMLTextAreaElement>('#profileForm [name=prompt]');
    await change(prompt, prompt.value + ' Keep it short.');
    await submitForm(mock, '#profileForm', 'save');
    expect(toastText()).toBe('Draft saved');
    expect($('.card .pill.warn').textContent).toBe('Draft');
    expect($('#profileState').textContent).toBe('Draft saved.');

    await submitForm(mock, '#profileForm', 'test');
    expect(toastText()).toBe('Fixture passed · schema, route, tools and budget validated');
    expect($('#profileState').textContent).toBe('Fixture passed for the last tested draft.');

    await submitForm(mock, '#profileForm', 'publish');
    expect(toastText()).toBe('Profile published for future runs');
    expect($('.card .pill.mint').textContent).toBe('Published');
    expect($('#profileState').textContent).toBe('Published revision 2.');
  });

  test('an editor must keep instructions, a tool and a daily budget that covers one call', async () => {
    const { mock } = await mountRoute('studio');
    await change($('#profileForm [name="day"]'), '0.01');
    await submitForm(mock, '#profileForm', 'save');
    expect(toastText()).toBe('Add instructions and a tool. The daily budget must cover one call.');
    expect(mock.calls.some((c) => c.operation === 'saveProfileDraft')).toBe(false);
  });

  test('the role list selects the role', async () => {
    const { mock } = await mountRoute('studio');
    await click($('.rolepick[data-arg="5"]'));
    await settled(mock);
    expect($('.rolepick[aria-current="true"]').getAttribute('data-arg')).toBe('5');
    expect($('.card h2 span').textContent).toBe('Challenger');
  });
});

describe('providers', () => {
  test('Check fixture verifies a provider and says so', async () => {
    const { mock } = await mountRoute('providers');
    await click($('[data-do="probe"]'));
    await settled(mock);
    expect(mock.calls.some((c) => c.operation === 'probeProvider')).toBe(true);
    expect(toastText()).toBe('Fixture configuration check passed');
  });

  test('the form follows the provider type and the credential method', async () => {
    const { mock } = await mountRoute('providers');
    await click($('[data-do="provider"][data-arg=""]'));
    await settled(mock);
    const form = $<HTMLFormElement>('#providerForm');
    const el = (n: string) => form.elements.namedItem(n) as HTMLInputElement;
    await change(el('type'), 'Groq');
    expect(el('endpoint').value).toBe('https://api.groq.com/openai/v1');
    expect(el('models').value).toBe('groq-reasoning-demo');
    expect($('#credField').children).toHaveLength(0);
    await change(el('method'), 'session');
    expect(el('key').type).toBe('password');
    expect(el('key').required).toBe(true);
    await change(el('method'), 'vault');
    expect(el('ref').value).toBe('vault:workspace/');
    expect(form.elements.namedItem('key')).toBeNull();
  });

  test('validation messages and a saved connection', async () => {
    const { mock } = await mountRoute('providers');
    await click($('[data-do="provider"][data-arg=""]'));
    await settled(mock);
    const form = $<HTMLFormElement>('#providerForm');
    const el = (n: string) => form.elements.namedItem(n) as HTMLInputElement;
    await change(el('name'), 'Team Groq');
    await change(el('type'), 'Groq');
    await change(el('method'), 'none');
    await submitForm(mock, '#providerForm');
    expect(toastText()).toBe('Choose fixture, session or vault credentials for this provider.');
    await change(el('method'), 'fixture');
    await change(el('endpoint'), 'https://user:pw@example.com/v1');
    await submitForm(mock, '#providerForm');
    expect(toastText()).toBe('Use an HTTP(S) base URL without embedded credentials or query parameters.');
    await change(el('endpoint'), 'https://api.groq.com/openai/v1');
    await submitForm(mock, '#providerForm');
    expect(toastText()).toBe('Saved to this workspace');
    expect(document.querySelector<HTMLDialogElement>('#dialog')!.open).toBe(false);
    expect(all('#main .tiles .card')).toHaveLength(7);
    expect(mock.calls.find((c) => c.operation === 'createProvider')!.body).toMatchObject({ name: 'Team Groq', method: 'fixture' });
  });

  test('a session key is sent once and never rendered back', async () => {
    const { mock } = await mountRoute('providers');
    await click($('[data-do="provider"][data-arg=""]'));
    await settled(mock);
    const form = $<HTMLFormElement>('#providerForm');
    const el = (n: string) => form.elements.namedItem(n) as HTMLInputElement;
    await change(el('name'), 'Session OpenAI');
    await change(el('method'), 'session');
    await change(el('key'), 'sk-demo-123');
    await submitForm(mock, '#providerForm');
    expect(document.body.innerHTML).not.toContain('sk-demo-123');
    expect(localStorage.length === 0 || !JSON.stringify({ ...localStorage }).includes('sk-demo-123')).toBe(true);
  });
});

describe('brokers', () => {
  test('the Alpaca environment switches the endpoint, and the draft is saved', async () => {
    const { mock } = await mountRoute('brokers');
    await click($('[data-do="broker"][data-arg="Alpaca"]'));
    await settled(mock);
    const form = $<HTMLFormElement>('#brokerForm');
    const el = (n: string) => form.elements.namedItem(n) as HTMLInputElement;
    expect(el('endpoint').value).toBe('https://paper-api.alpaca.markets');
    await change(el('environment'), 'Live');
    expect(el('endpoint').value).toBe('https://api.alpaca.markets');
    await change(el('environment'), 'Paper');
    expect(el('endpoint').value).toBe('https://paper-api.alpaca.markets');
    await change(el('alias'), 'Desk paper');
    await submitForm(mock, '#brokerForm');
    expect(toastText()).toBe('Saved to this workspace');
    expect(mock.calls.find((c) => c.operation === 'saveConnectionDraft')!.body).toMatchObject({ environment: 'Paper', alias: 'Desk paper' });
    expect(all('#main .tiles .pill').map((p) => p.textContent)).toContain('Draft configured');
  });
});

describe('lab', () => {
  test('a comparison runs on the mandate strategy and fills the table', async () => {
    const { mock } = await mountRoute('lab');
    expect($('#main .empty').textContent).toBe('Run a comparison to see illustrative cost differences on identical triggers.');
    await change($('#evalForm [name="dataset"]'), 'Wide-spread session');
    await submitForm(mock, '#evalForm');
    const call = mock.calls.find((c) => c.operation === 'startEvaluation')!;
    expect(call.url).toContain('/strategy-versions/');
    expect(call.body).toEqual({ dataset: 'Wide-spread session', capital: '2050' });
    const cells = all('#main tbody tr').map((r) => [...r.children].map((c) => c.textContent));
    expect(cells).toEqual([
      ['Wide-spread session', 'Baseline', '$0.00', '0'],
      ['Wide-spread session', 'News analyst', '−$0.16', '0'],
      ['Wide-spread session', 'Full team', '−$0.84', '0'],
    ]);
  });
});

describe('reads behind the controls', () => {
  test('the strategy card reads the strategy version', async () => {
    const { mock } = await mountRoute('strategies');
    mock.override('getStrategyVersion', (s: any) => ({ ...s, description: 'Read from the version itself.' }));
    await click($('[data-do="strategy"][data-arg="0"]'));
    await settled(mock);
    expect(mock.calls.filter((c) => c.operation === 'getStrategyVersion')).toHaveLength(1);
    expect($('#dialogBody').textContent).toContain('Read from the version itself.');
  });

  test('the lab polls a running evaluation until it completes', async () => {
    const running = {
      evaluation_id: '00000000-0000-4000-8000-00000000e001', strategy_version_id: 'event-continuation@3', dataset: 'Earnings session',
      capital: '2050.00', status: 'running', created_at: '2026-11-20T15:10:00Z',
      variants: [{ variant: 'baseline', label: 'Baseline', net_result: null, trade_count: null, model_cost: null }],
    };
    const done = { ...running, status: 'complete', variants: [{ ...running.variants[0], net_result: '27.24', trade_count: 1 }] };
    let complete = false;
    const { mock } = await mountRoute('lab', {}, (m) => {
      m.world!.evaluations.unshift(running);
      m.override('listEvaluations', () => ({ items: [complete ? done : running] }));
      m.override('getEvaluation', () => ((complete = true), done));
    });
    expect($('#main tbody').textContent).toContain('Pending');
    await waitFor(() => expect($('#main tbody').textContent).toContain('$27.24'), { timeout: 4000 });
    expect(mock.calls.filter((c) => c.operation === 'getEvaluation')).toHaveLength(1);
  });

  test.each([
    ['studio', 'listModelProfiles'],
    ['providers', 'listProviders'],
    ['brokers', 'listConnections'],
    ['lab', 'listEvaluations'],
    ['strategies', 'listStrategyVersions'],
    ['models', 'listModelCatalog'],
  ] as const)('%s shows a failed %s read as a notice, not as loading forever', async (route, operation) => {
    // the screen asks again once, so the read fails twice
    await mountRoute(route, {}, (mock) => {
      mock.failNext(operation, 503, 'UNAVAILABLE', 'Desk is unavailable.');
      mock.failNext(operation, 503, 'UNAVAILABLE', 'Desk is unavailable.');
    });
    await waitFor(() => expect($('#main').textContent).toContain('Desk is unavailable.'));
    expect($('#main').textContent).not.toContain('Loading…');
  });
});

describe('provider checks', () => {
  const sessionProvider = (r: any) => ({
    ...r,
    items: r.items.map((p: any, i: number) => (i ? p : { ...p, credential: 'session', credential_label: 'Re-enter session key', verified: true })),
  });

  test('a session provider without its key asks for the key first', async () => {
    const { mock } = await mountRoute('providers', {}, (m) => m.override('listProviders', sessionProvider));
    await click($('[data-do="probe"]'));
    await settled(mock);
    expect(toastText()).toBe('Re-enter a session demo key first.');
    expect(mock.calls.some((c) => c.operation === 'probeProvider')).toBe(false);
    expect($('#dialogTitle').textContent).toBe('Edit provider connection');
    expect($('#providerForm [name="key"]').hasAttribute('required')).toBe(true);
  });

  test('a queued check is not reported as passed', async () => {
    const { mock } = await mountRoute('providers');
    mock.override('probeProvider', (p: any) => ({ ...p, credential: 'vault:team/key', verified: false, last_check: { status: 'queued' } }));
    await click($('[data-do="probe"]'));
    await settled(mock);
    expect(toastText()).toBe('Provider check queued');
  });

  test('a refused edit keeps the dialog open and shows the server message', async () => {
    const { mock } = await mountRoute('providers');
    await click(document.querySelectorAll('[data-do="provider"]:not([data-arg=""])')[0]!);
    await settled(mock);
    mock.failNext('updateProvider', 422, 'VALIDATION', 'Keep models that published agent profiles use.');
    await submitForm(mock, '#providerForm');
    expect(toastText()).toBe('Keep models that published agent profiles use.');
    expect(document.querySelector<HTMLDialogElement>('#dialog')!.open).toBe(true);
  });

  test('a queued metered draft test is not reported as a failed fixture', async () => {
    const { mock } = await mountRoute('studio');
    mock.override('testProfileDraft', (r: any) => ({ ...r, passed: false, checks: [], check: { status: 'queued' } }));
    await submitForm(mock, '#profileForm', 'test');
    expect(toastText()).toBe('Metered draft test queued');
  });
});

describe('rules carried from the reference', () => {
  test('a provider edit cannot drop a model a published profile uses', async () => {
    const { mock } = await mountRoute('providers');
    await click(document.querySelectorAll('[data-do="provider"]:not([data-arg=""])')[0]!);
    await settled(mock);
    await change($('#providerForm [name="models"]'), 'something-else');
    await submitForm(mock, '#providerForm');
    expect(toastText()).toBe('Keep models that published agent profiles use.');
    expect(mock.calls.some((c) => c.operation === 'updateProvider')).toBe(false);
  });

  test('choosing a model on the fallback provider clears that fallback', async () => {
    const { mock } = await mountRoute('models', {}, (m) => {
      m.world!.profiles[0].published.fallback = m.world!.providers[1].id;
    });
    const select = $<HTMLSelectElement>('#m-0');
    const target = [...select.options].find((o) => o.textContent === 'claude-swift-demo · Fast')!.value;
    await change(select, target);
    await settled(mock);
    const saved = mock.calls.find((c) => c.operation === 'saveProfileDraft')!.body as { fallback: string; provider: string };
    expect(saved.provider).toBe(target.split('|')[0]);
    expect(saved.fallback).toBe('');
  });
});
