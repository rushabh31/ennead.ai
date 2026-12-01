// @vitest-environment jsdom
/**
 * Rulings §5: no UI-composed string on the desk says "issuer" or "confirmed" about vendor news. The desk renders
 * server titles and details verbatim; its own copy never uses either word, except the stop-protection strings
 * of the unprotected item ("confirmed" there is about the stop, not news).
 */
import { readFileSync, readdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, test } from 'vitest';
import { tapeRows } from '../../room/model';
import { deskQueueTitles, toDeskItems, type AttentionItem } from '../../screens/desk/queue';
import { $, renderDesk } from './helpers';

const WORDS = /\b(issuer|confirmed)\b/i;
const VENDOR = 'Market News reports a guidance raise for KITE. Vendor-reported.';

describe('vendor wording on the desk', () => {
  test('Market world: a vendor-reported rationale, no "issuer" or "confirmed" in the desk text', async () => {
    let market = false;
    await renderDesk('desk', (m) => {
      m.finishRun('Declined');
      const mandate = m.world!.mandates.find((x) => x.env === 'paper')!;
      const r = m.world!.newRun(mandate, '', { symbol: 'KITE' });
      m.advance(11, r.uuid);
      m.override('getRunSnapshot', (b: any) => {
        if (b.run.run_source !== 'market') return b;
        market = true;
        const rows = tapeRows(b);
        const news = rows.find((x) => x.role === 1)!;
        const sel = rows.find((x) => x.role === 4)!;
        // the server's Market rows: vendor wording only (A §4.4)
        const clean = (x: any) =>
          x.seq === news.seq ? { ...x, title: 'News reviewed', detail: VENDOR } : WORDS.test(x.detail ?? '') ? { ...x, detail: 'Checked.' } : x;
        return {
          ...b,
          rationale_seqs: [news.seq, sel.seq],
          transcript: (b.transcript ?? []).map(clean),
          events: b.events.map((e: any) => (e.display ? { ...e, display: clean({ ...e.display, seq: e.seq }) } : e)),
        };
      });
    });
    expect(market).toBe(true);
    expect($('.qhead h1').textContent).toBe('Approve or decline a paper order');
    const main = $('#main').cloneNode(true) as HTMLElement;
    main.querySelectorAll('section.callcard').forEach((e) => e.remove());
    expect(main.textContent).toContain(VENDOR);
    expect(main.textContent).not.toMatch(WORDS);
  });

  test('queue titles never say either word', () => {
    const all: AttentionItem[] = [
      { kind: 'decision', run_id: 'r', display_id: 'R-1', decision_id: 'd', symbol: 'KITE', expires_at: '2026-11-20T15:15:00Z', environment: 'paper' },
      { kind: 'entries_paused', environment: 'paper' },
      { kind: 'mandate_paused', mandate_id: 'm', mandate_name: 'M' },
      { kind: 'models_staged', staged: 2, environment: 'paper' },
    ];
    for (const env of ['paper', 'live'] as const) for (const t of deskQueueTitles(toDeskItems({ items: all }), env)) expect(t).not.toMatch(WORDS);
  });

  test('no desk copy literal uses either word, except the unprotected-stop strings', () => {
    const dir = resolve(process.cwd(), 'src/screens/desk');
    const files = [resolve(process.cwd(), 'src/screens/desk.tsx'), ...readdirSync(dir).filter((f) => /\.tsx?$/.test(f)).map((f) => resolve(dir, f))];
    const allowed = ['Shares held without a confirmed stop', ' confirmed protected'];
    const hits: string[] = [];
    for (const f of files) {
      // copy is string literals and JSX text; comments and identifiers (`confirmed_protective_qty`) are not
      const src = readFileSync(f, 'utf8').replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/.*$/gm, '');
      const copy = [...(src.match(/'[^'\n]*'|"[^"\n]*"|`[^`]*`/g) ?? []), ...[...src.matchAll(/>([^<>{}]+)</g)].map((m) => m[1]!)];
      for (const lit of copy) if (WORDS.test(lit) && !allowed.some((a) => lit.includes(a))) hits.push(f.split('/').pop() + ': ' + lit.trim());
    }
    expect(hits).toEqual([]);
  });
});
