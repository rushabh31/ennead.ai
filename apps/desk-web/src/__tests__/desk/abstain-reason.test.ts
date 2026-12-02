// @vitest-environment jsdom
import { describe, expect, test } from 'vitest';
import { abstainReason, LIMIT_REASON_CODES } from '../../screens/desk/AutoPanel';

const MOCK = 'One of your limits was not met.';

describe('AutoPanel: why an abstained run passed', () => {
  test('a policy or limit rejection code shows the mock sentence, whatever the text', () => {
    expect(abstainReason('Spread exceeds the 15 bp ceiling.', 'SPREAD_LIMIT')).toBe(MOCK);
    expect(abstainReason('Daily loss limit reached.', 'LOSS_LIMIT')).toBe(MOCK);
    expect(abstainReason('The plan broke a mandate rule', 'POLICY_REJECTED')).toBe(MOCK);
    for (const code of LIMIT_REASON_CODES) expect(abstainReason('anything', code)).toBe(MOCK);
  });
  test('any other reason code shows the server own text, closed with a full stop', () => {
    expect(abstainReason('The model provider is unavailable', 'PROVIDER_OUTAGE')).toBe('The model provider is unavailable.');
    expect(abstainReason('A role returned output that did not match its schema.', 'SCHEMA_FAILURE')).toBe('A role returned output that did not match its schema.');
    expect(abstainReason('The research deadline passed', 'DEADLINE')).toBe('The research deadline passed.');
    // a state, not a limit: the server says which
    expect(abstainReason('Mandate is paused.', 'MANDATE_PAUSED')).toBe('Mandate is paused.');
    expect(abstainReason('Live trading is disabled.', 'LIVE_DISABLED')).toBe('Live trading is disabled.');
  });
  test('an unknown or missing code is "other": the server text, never a guessed limit', () => {
    expect(abstainReason('The research model timed out', 'SOMETHING_NEW')).toBe('The research model timed out.');
    expect(abstainReason('No setup met the entry rules.')).toBe('No setup met the entry rules.');
    expect(abstainReason('No setup met the entry rules.', null)).toBe('No setup met the entry rules.');
  });
  test('no text: the mock sentence for a limit code or no code at all, nothing for a known other code', () => {
    for (const none of [null, undefined, '', '  ']) {
      expect(abstainReason(none)).toBe(MOCK);
      expect(abstainReason(none, 'SPREAD_LIMIT')).toBe(MOCK);
      // a provider outage with no message is still not a limit
      expect(abstainReason(none, 'PROVIDER_OUTAGE')).toBe('');
    }
  });
});
