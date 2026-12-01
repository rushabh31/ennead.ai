// @vitest-environment jsdom
/**
 * Rulings §20: an open receipt dialog re-reads the receipt when the run's event stream reports a new receipt revision
 * (`receipt.published`, one per revision, its payload naming the revision). Real wiring: the mock server's event hub,
 * `api/sse.ts`, and the receipt reads against the mock.
 */
import { describe, expect, test } from 'vitest';
import type { Mock } from '../../mocks';
import { $, act, click, dialogHtml, driveTo, mountRoute, settled } from './helpers';

const provisional = (body: any) => ({ ...body, revision: 1, status: 'provisional', net_contribution: '26.45' });
const finalRev = (body: any) => ({ ...body, revision: 2, status: 'final', net_contribution: '26.40' });
const wait = (ms = 30) => act(async () => void (await new Promise((d) => setTimeout(d, ms))));

/** Appends a trace event to the seeded run's log and sends it on the run's open streams, as the server does. */
async function publish(mock: Mock, type: string, payload: object) {
  const world = (mock as any).world;
  const run = world.runs.find((r: any) => r.uuid === mock.seedRunId);
  const { display: _display, ...last } = run.events.at(-1);
  const event = { ...last, event_id: crypto.randomUUID(), seq: last.seq + 1, type, payload, tape: false, summary: type };
  run.events.push(event);
  await act(async () => world.hub.emit(run.uuid, 'trace', event, event.seq));
}

const receiptReads = (mock: Mock) => mock.calls.filter((c) => c.operation === 'getTradeReceipt').length;

describe('receipts: an open dialog follows the run stream', () => {
  test('provisional 26.45, then final 26.40 when the stream reports a new receipt revision', async () => {
    const { mock } = await mountRoute('receipts', {}, (mock) => {
      mock.override('getTradeReceipt', provisional);
      return driveTo('Closed')(mock);
    });
    await click($('[data-do=receipt][data-arg=R-1042]'));
    await settled(mock);
    await wait();
    expect(dialogHtml()).toContain('<span class="pill warn">Provisional</span>');
    expect(dialogHtml()).toContain('+$26.45');
    const before = receiptReads(mock);

    // an unrelated event, or the revision already shown, reads nothing
    await publish(mock, 'usage.recorded', {});
    await publish(mock, 'receipt.published', { revision: 1, status: 'provisional' });
    await wait();
    expect(receiptReads(mock)).toBe(before);

    // the pending fee and the model invoice are booked: revision 2 is final
    mock.override('getTradeReceipt', finalRev);
    await publish(mock, 'receipt.published', { revision: 2, status: 'final', net_contribution: '26.40' });
    await settled(mock);
    await wait();

    expect(dialogHtml()).toContain('+$26.40');
    expect(dialogHtml()).not.toContain('+$26.45');
    expect(dialogHtml()).not.toContain('Provisional');
    expect(dialogHtml()).not.toContain('Final figures arrive');
    expect(receiptReads(mock)).toBe(before + 1);

    // final: the dialog's stream is closed, a later event reads nothing, and nothing polls
    await publish(mock, 'receipt.published', { revision: 3, status: 'final' });
    await wait(100);
    expect(receiptReads(mock)).toBe(before + 1);
  });

  test('a final receipt opens no stream', async () => {
    const opened: string[] = [];
    const { mock } = await mountRoute('receipts', {}, driveTo('Closed'));
    const Original = globalThis.EventSource;
    (globalThis as any).EventSource = class extends (Original as any) {
      constructor(url: string) {
        super(url);
        opened.push(url);
      }
    };
    try {
      await click($('[data-do=receipt][data-arg=R-1042]'));
      await settled(mock);
      await wait();
      expect(dialogHtml()).not.toContain('Provisional');
      expect(opened).toEqual([]);
    } finally {
      (globalThis as any).EventSource = Original;
    }
  });
});
