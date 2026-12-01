import { expect, test } from 'vitest';
import { money, moneyStr, smoney } from '../../ui/format';

test('money formats decimal strings exactly, with no float round trip', () => {
  expect(moneyStr('25884.60')).toBe('$25,884.60');
  expect(money('0.10')).toBe('$0.10');
  expect(moneyStr('-12.5')).toBe('-$12.50');
  expect(moneyStr('12345678901234.56')).toBe('$12,345,678,901,234.56');
});

test('smoney carries the sign, zero is plus', () => {
  expect(smoney('1.2')).toBe('+$1.20');
  expect(smoney('-1.2')).toBe('−$1.20');
  expect(smoney('0.00')).toBe('+$0.00');
  expect(smoney('-0.00')).toBe('+$0.00');
  expect(smoney('+3')).toBe('+$3.00');
});
