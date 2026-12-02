// @vitest-environment jsdom
/** A receipt dialog whose stream ends at once (a terminal run replayed, then `end`) still reaches the final receipt. */
import { describe, expect, test } from 'vitest';
import { showReceipt } from '../../components/ReceiptDialog';
import { $, act, click, dialogHtml, driveTo, mountRoute } from './helpers';

describe('receipts: stream end', () => {
  test('a provisional receipt whose stream ends immediately is read again and shows the final net contribution', async () => {
    const { mock } = await mountRoute('receipts', {}, driveTo('Closed'));
    let reads = 0;
    let finalNet = '';
    mock.override('getRunReceipt', (r: any) => {
      reads++;
      finalNet = r.net_contribution;
      return reads <= 1 ? { ...r, status: 'provisional', net_contribution: '1.11' } : { ...r, status: 'final' };
    });
    // every stream opened from now on delivers `end` straight away
    class EndingSource {
      onopen: (() => void) | null = null;
      onerror: (() => void) | null = null;
      readyState = 0;
      constructor() {}
      addEventListener(type: string, fn: (e: unknown) => void) {
        if (type === 'end') setTimeout(() => fn({ data: '{}' }), 0);
      }
      close() {
        this.readyState = 2;
      }
    }
    const saved = (globalThis as any).EventSource;
    (globalThis as any).EventSource = EndingSource;
    try {
      await act(async () => showReceipt('00000000-0000-4000-8000-000000001042', undefined, { displayId: 'R-1042', status: 'Closed' }));
      await act(async () => void (await new Promise((d) => setTimeout(d, 50))));
      expect(dialogHtml()).toContain('Provisional');
      await act(async () => void (await new Promise((d) => setTimeout(d, 1500))));
      expect(reads).toBeGreaterThanOrEqual(2);
      expect(dialogHtml()).not.toContain('Provisional');
      expect($('#dialogBody .receipt-tot').textContent).toContain(finalNet.replace(/^-/, ''));
    } finally {
      (globalThis as any).EventSource = saved;
    }
  });
});
