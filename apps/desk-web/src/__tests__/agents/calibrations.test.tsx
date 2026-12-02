// @vitest-environment jsdom
/** The Calibrations section of the strategy card dialog (design 7.6): server strings, typed phrase, digest, revoke. */
import { describe, expect, test } from 'vitest';
import { $, change, click, mountRoute, settled } from './helpers';

const dialog = () => $('#dialog');
const calls = (mock: { calls: { operation: string; body?: unknown; headers: Record<string, string> }[] }, op: string) =>
  mock.calls.filter((c) => c.operation === op);

async function openCard(version: string) {
  const m = await mountRoute('strategies');
  const i = m.mock.world!.strategies.findIndex((s: { strategy_version_id: string }) => s.strategy_version_id === version);
  await click($(`#main [data-do=strategy][data-arg="${i}"]`));
  await settled(m.mock);
  return m;
}
const block = (label: string) => dialog().querySelector<HTMLFormElement>(`form[aria-label="Calibration ${label}"]`)!;
const labelOf = (symbol: string) => [...dialog().querySelectorAll('p.mono')].find((p) => p.textContent!.startsWith(symbol + ' ·'))!.textContent!.split(' · ')[1]!;

describe('calibrations section', () => {
  test('lists this version only, newest first, with the fixed line and server strings', async () => {
    const { mock } = await openCard('trend-following@4');
    expect(calls(mock, 'listCalibrations')).toHaveLength(1);
    expect((calls(mock, 'listCalibrations')[0] as { url?: string }).url).toContain('strategy_version_id=trend-following%404');
    const text = dialog().textContent!;
    expect(text).toContain('Calibrations');
    expect(text).toContain('A calibration is evidence from past data. It does not promise a profit. Live trading has never run against real Alpaca.');
    expect(text).toContain('AAPL · cal-');
    expect(text).toContain('MSFT · cal-');
    expect(text).not.toContain('NVDA');
    expect(text).toContain('84 trades · 31 sessions');
    expect(text).toContain('7.82 bp');
    expect(text).toContain('10 of 10');
    expect(text).toContain('4 of 10');
  });

  test('a failing calibration shows its reasons in plain words and offers no approval', async () => {
    await openCard('range-breakout@2');
    expect(dialog().textContent).toContain('Too few trades in the evaluation window.');
    expect(dialog().textContent).toContain('No model support');
    const section = dialog().querySelector('section[aria-label="Calibrations"]')!;
    expect([...section.querySelectorAll('button')].some((b) => b.textContent === 'Approve for live')).toBe(false);
  });

  test('approval needs the paper record and the exact phrase, then sends phrase and digest', async () => {
    const { mock } = await openCard('trend-following@4');
    const aapl = block(labelOf('AAPL'));
    const msft = block(labelOf('MSFT'));
    const approve = (f: HTMLFormElement) => [...f.querySelectorAll('button')].find((b) => b.textContent === 'Approve for live')!;
    // 4 of 10 paper trades: disabled even with the phrase typed
    const phraseM = /Type (APPROVE CALIBRATION cal-[0-9a-f]{8}) to approve/.exec(msft.textContent!)![1]!;
    await change(msft.querySelector('input')!, phraseM);
    expect(approve(msft).disabled).toBe(true);
    // 10 of 10: disabled until the exact phrase
    const phrase = /Type (APPROVE CALIBRATION cal-[0-9a-f]{8}) to approve/.exec(aapl.textContent!)![1]!;
    expect(approve(aapl).disabled).toBe(true);
    await change(aapl.querySelector('input')!, phrase.toLowerCase());
    expect(approve(aapl).disabled).toBe(true);
    await change(aapl.querySelector('input')!, phrase);
    expect(approve(aapl).disabled).toBe(false);
    await click(approve(aapl));
    await settled(mock);
    const [call] = calls(mock, 'approveCalibration');
    expect(call!.body).toMatchObject({ confirm: phrase });
    expect((call!.body as { digest: string }).digest).toMatch(/^sha256:[0-9a-f]{64}$/);
    expect(call!.headers['idempotency-key']).toBeTruthy();
    expect(block(labelOf('AAPL')).textContent).toContain('Approved for live');
  });

  test('revoke is one button and shows the revoked status', async () => {
    const { mock } = await openCard('trend-following@4');
    const f = block(labelOf('MSFT'));
    await click([...f.querySelectorAll('button')].find((b) => b.textContent === 'Revoke')!);
    await settled(mock);
    expect(calls(mock, 'revokeCalibration')).toHaveLength(1);
    expect(block(labelOf('MSFT')).textContent).toContain('Revoked');
    expect([...block(labelOf('MSFT')).querySelectorAll('button')].some((b) => b.textContent === 'Revoke')).toBe(false);
  });

  test('empty state', async () => {
    const m = await mountRoute('strategies', {}, (mock) => mock.override('listCalibrations', () => ({ items: [] })));
    await click($('#main [data-do=strategy][data-arg="0"]'));
    await settled(m.mock);
    expect(dialog().textContent).toContain('No calibrations yet. Run deskctl calibrate.');
  });
});
