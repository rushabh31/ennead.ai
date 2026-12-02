// @vitest-environment jsdom
/**
 * Real desk 6.2 rows 16 and 18: the mandate's shortlist switch and the Performance header on a real workspace; demo-scenario
 * text a real workspace hides.
 * deviations: mandate-follow-switch, performance-real-sub, real-wording-audit-settings, real-fixture-text
 */
import { describe, expect, test } from 'vitest';
import { makeReal } from '../../mocks/handlers/discovery';
import { buttonByText } from '../helpers/app';
import { $, act, fireEvent, mountRoute, settled } from '../agents/helpers';

const sub = () => $('#main .pagehead p').textContent;

describe('mandate-follow-switch: mandates on a real workspace', () => {
  test("the shortlist switch is saved with putMandateDiscovery, only when it changed", async () => {
    const { mock } = await mountRoute('mandates', {}, makeReal);
    await act(async () => void fireEvent.click(buttonByText('Edit limits')));
    await settled(mock);
    const sw = $('#mandateForm button.switch[role=switch]');
    expect(sw.closest('label')!.querySelector('span')!.textContent).toBe("Trade the crew's shortlist");
    expect(sw.getAttribute('aria-checked')).toBe('false');
    await act(async () => void fireEvent.click(sw));
    await act(async () => void fireEvent.submit($('#mandateForm')));
    await settled(mock);
    const sent = mock.calls.filter((c) => c.operation === 'putMandateDiscovery');
    expect(sent.map((c) => c.body)).toEqual([{ follow_discovery: true }]);
    expect(sent[0]!.url).toContain(mock.calls.find((c) => c.operation === 'patchMandate')!.url.split('/')[3]);
  });

  test('saving without touching the switch sends no discovery call', async () => {
    const { mock } = await mountRoute('mandates', {}, makeReal);
    await act(async () => void fireEvent.click(buttonByText('Edit limits')));
    await settled(mock);
    await act(async () => void fireEvent.submit($('#mandateForm')));
    await settled(mock);
    expect(mock.calls.filter((c) => c.operation === 'putMandateDiscovery')).toHaveLength(0);
  });

  const warning = 'Saving this changes your live terms and locks live access until you type GO LIVE again.';
  const newMandate = async (variant: { env?: 'live' }) => {
    const { mock } = await mountRoute('mandates', variant, makeReal);
    await act(async () => void fireEvent.click($('[data-do=mandate][data-arg=""]')));
    await settled(mock);
    return $('#mandateForm button.switch').closest('label')!.querySelector('small')?.textContent;
  };
  test('live-relock-warning: a live mandate warns under the switch that saving re-locks live access', async () => {
    expect(await newMandate({ env: 'live' })).toBe(warning);
  });
  test('a paper mandate has no re-lock warning', async () => {
    expect(await newMandate({})).toBeUndefined();
  });

  test('the demo workspace has no switch', async () => {
    const demo = await mountRoute('mandates');
    await act(async () => void fireEvent.click(buttonByText('Edit limits')));
    await settled(demo.mock);
    expect(document.querySelector('#mandateForm button.switch')).toBeNull();
  });
});

describe('performance-real-sub: performance header', () => {
  test('a real paper book drops "fixture" and "simulated results"', async () => {
    await mountRoute('performance', {}, makeReal);
    expect(sub()).toBe('Closed trades · attributed economics in USD');
  });
  test('the demo paper book is as today', async () => {
    await mountRoute('performance');
    expect(sub()).toBe('Closed fixture trades · attributed economics in USD · simulated results');
  });
});

describe('real-wording-audit-settings: activity log and settings on a real workspace', () => {
  const schemaRow = () => [...document.querySelectorAll('#main *')].some((e) => e.children.length === 0 && /^Fixture v/.test(e.textContent ?? ''));
  test('a real activity log drops "simulated"', async () => {
    await mountRoute('audit', {}, makeReal);
    expect(sub()).toBe('Workspace configuration changes and trading events.');
  });
  test('the demo activity log keeps it', async () => {
    await mountRoute('audit');
    expect(sub()).toBe('Workspace configuration changes and simulated trading events.');
  });
  test('real settings hide the fixture schema row', async () => {
    const { mock } = await mountRoute('settings', {}, makeReal);
    await settled(mock);
    expect(schemaRow()).toBe(false);
  });
  test('demo settings keep it', async () => {
    const { mock } = await mountRoute('settings');
    await settled(mock);
    expect(schemaRow()).toBe(true);
  });
});

describe('real-fixture-text: demo-scenario text on a real workspace', () => {
  const main = () => $('#main').textContent ?? '';
  test('the evaluation lab refuses the fixture comparison on a real workspace', async () => {
    await mountRoute('lab', {}, makeReal);
    expect(buttonByText('Run fixture comparison').hasAttribute('disabled')).toBe(true);
    expect(main()).toContain('This workspace trades real market data only. Recorded sessions are not available.');
  });
  test('the demo lab is as today', async () => {
    await mountRoute('lab');
    expect(buttonByText('Run fixture comparison').hasAttribute('disabled')).toBe(false);
    expect(main()).not.toContain('Recorded sessions are not available');
  });
  const simulator = async (real: boolean) => {
    const { mock } = await mountRoute('brokers', {}, real ? makeReal : undefined);
    await settled(mock);
    await act(async () => void fireEvent.click(buttonByText('Inspect simulator')));
    return document.body.textContent ?? '';
  };
  test('the simulator dialog does not describe the seeded KITE scenario on a real workspace', async () => {
    expect(await simulator(true)).not.toContain('seeded KITE scenario');
  });
  test('the demo simulator dialog keeps it', async () => {
    expect(await simulator(false)).toContain('seeded KITE scenario');
  });
  /** Live access with the broker step saved, so the paper-proof step is the current one. */
  const proofStep = async (real: boolean) => {
    const { mock } = await mountRoute('golive', {}, real ? makeReal : undefined);
    await settled(mock);
    fireEvent.change($('#liveBrokerForm [name=alias]'), { target: { value: 'Main' } });
    fireEvent.change($('#liveBrokerForm [name=ref]'), { target: { value: 'vault:broker/main' } });
    await act(async () => void fireEvent.submit($('#liveBrokerForm')));
    await settled(mock);
    return main();
  };
  test('live access asks for a proposal, not the KITE proposal, on a real workspace', async () => {
    const text = await proofStep(true);
    expect(text).not.toContain('KITE');
    expect(text).toContain('approve a proposal in the Agent Room');
  });
  test('the demo live access keeps the KITE proposal', async () => {
    expect(await proofStep(false)).toContain('approve the KITE proposal in the Agent Room');
  });
});
