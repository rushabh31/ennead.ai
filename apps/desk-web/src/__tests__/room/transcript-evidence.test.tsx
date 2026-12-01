// @vitest-environment jsdom
/** A transcript row's evidence: D's EvidenceBehind with every card whose `event_seqs` names the row; no read while closed. */
import { waitFor } from '@testing-library/react';
import { describe, expect, test } from 'vitest';
import type { Mock } from '../../mocks';
import { $, click, renderRoom, settled } from './helpers';

const card = (number: number, seqs: number[], title: string) => ({
  number,
  ref: 'E-' + number + '@1',
  section: 'why',
  type: 'Check',
  role: 1,
  bar: 4,
  event_seqs: seqs,
  seen_at_label: '10:04:10',
  title,
  body: title + ' body.',
  source_label: 'Desk',
  verification: 'computed',
  facts: [],
  untrusted: false,
  syndicated_of: null,
  correction_of: null,
});

const evidenceReads = (m: Mock) => m.calls.filter((c) => c.operation === 'getRunEvidence').length;

describe('evidence behind a transcript line', { timeout: 20_000 }, () => {
  test('no Evidence kv cell; no read while closed; cards matched by seq, one card under two rows', async () => {
    let seqs: number[] = [];
    const { mock } = await renderRoom({
      prepare: async (m) => {
        m.world!.runs.forEach((r) => (r.paused = true));
        const snap = (await (await m.fetch(`/v1/runs/${m.seedRunId}/snapshot?environment=paper`)).json()) as { transcript: { seq: number }[] };
        seqs = [...new Set(snap.transcript.map((r) => r.seq))];
        // card 1 backs every line (many rows), card 2 every line too, card 3 a line that does not exist
        m.override('getRunEvidence', (r: any) => ({
          ...r,
          cards: [card(1, seqs, 'Shared check'), card(2, seqs, 'Only the newest'), card(3, [-1], 'The first')],
        }));
      },
    });
    expect(evidenceReads(mock)).toBe(0);
    const rows = () => [...document.querySelectorAll<HTMLButtonElement>('#feedList .fi')];
    // the newest row (first in the list)
    await click(rows()[0]!);
    await settled(mock);
    expect(evidenceReads(mock)).toBeGreaterThan(0);
    const detail = $('#feedList .fdetail');
    expect([...detail.querySelectorAll('.kv small')].map((s) => s.textContent)).not.toContain('Evidence');
    await waitFor(() => expect(detail.textContent).toContain('Evidence behind this line · 2'));
    expect(detail.textContent).toContain('Shared check');
    expect(detail.textContent).toContain('Only the newest');
    expect(detail.textContent).not.toContain('The first');
    // EvidenceBehind sits between the .kv and the developer event
    const kids = [...detail.children].map((c) => c.tagName.toLowerCase() + (c.className ? '.' + c.className : ''));
    expect(kids[0]).toBe('div.kv');
    expect(kids.at(-1)).toBe('details');
    expect(kids.slice(1, -1)).toEqual(['div.eyebrow', 'div.evgrid']);
    // the same card under a second row
    await click(rows()[0]!);
    await click(rows()[1]!);
    await waitFor(() => expect($('#feedList .fdetail').textContent).toContain('Shared check'));
  });
});
