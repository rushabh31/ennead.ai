// @vitest-environment node
/** getRunEvidence (A §4.4) and getAttention (A §4.6) of the mock world, and the Market run's vendor wording. */
import { describe, expect, it } from 'vitest';
import { createMock, type Mock } from '../../mocks';
import { EVID } from '../../mocks/reference';

const PAPER = '00000000-0000-4000-8000-000000000002';
type Json = Record<string, any>;
const get = async (mock: Mock, url: string): Promise<Json> => (await mock.fetch(url)).json();
const evidenceOf = (mock: Mock, runId: string, query = '') => get(mock, `/v1/runs/${runId}/evidence?environment=paper${query}`);
const SYNTHETIC = ['synthetic_issuer_release', 'syndication', 'commentary'];
/** rulings §18: honest provenance per card type on fixture runs */
const HONEST: Record<string, string> = { Snapshot: 'snapshot', Broker: 'broker', Ledger: 'ledger' };

describe('getRunEvidence: fixture run (the reference EVID copy)', () => {
  it('cards up to the clock, numbered E-n in citation order, linked to the events that cite them', async () => {
    const mock = createMock({ engine: 'ennead' });
    const ev = await evidenceOf(mock, mock.seedRunId);
    expect(ev).toMatchObject({ run_id: mock.seedRunId, run_source: 'fixture', as_of_bar: 10, independent_events: 1 });
    expect(ev.cards.map((c: Json) => c.number)).toEqual([10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24]);
    const snap = await get(mock, `/v1/runs/${mock.seedRunId}/snapshot?environment=paper`);
    const titleOf = (seq: number) => snap.transcript.find((x: Json) => x.seq === seq).title;
    expect(ev.cards.find((c: Json) => c.number === 14).event_seqs.map(titleOf)).toEqual(['Release verified']);
    expect(ev.cards.find((c: Json) => c.number === 24).event_seqs.map(titleOf)).toEqual(['Plan v1 proposed']);
    const card = ev.cards.find((c: Json) => c.number === 11);
    const ref = EVID.find((x) => x[0] === 11)!;
    expect(card).toMatchObject({ ref: 'E-11@1', section: 'why', type: 'News', role: 1, bar: 4, title: ref[4], body: ref[5], seen_at_label: '09:58:12', untrusted: false });
    mock.dispose();
  });

  it('source_label is the source name only; verification is the honest provenance of each card (rulings §18)', async () => {
    const mock = createMock({ engine: 'ennead' });
    mock.approveSeed();
    mock.advance(23);
    const ev = await evidenceOf(mock, mock.seedRunId);
    for (const c of ev.cards) {
      expect(c.source_label).not.toMatch(/synthetic|vendor-reported|·\s*seen/);
      if (c.type === 'News') expect(['synthetic_issuer_release', 'syndication']).toContain(c.verification);
      else expect(c.verification, `E-${c.number}`).toBe(HONEST[c.type] ?? 'computed');
    }
    expect(ev.cards.some((c: Json) => c.verification === 'commentary')).toBe(false);
    expect(ev.cards.find((c: Json) => c.number === 10).verification).toBe('snapshot');
    expect(ev.cards.find((c: Json) => c.number === 26).verification).toBe('broker');
    expect(ev.cards.find((c: Json) => c.number === 36).verification).toBe('ledger');
    expect(ev.cards.find((c: Json) => c.number === 20).verification).toBe('computed');
    expect(ev.cards.find((c: Json) => c.number === 11).verification).toBe('synthetic_issuer_release');
    expect(ev.cards.find((c: Json) => c.number === 12)).toMatchObject({ verification: 'syndication', syndicated_of: 'E-11@1' });
    mock.dispose();
  });

  it('numbers never shift as the clock moves; ?bar= replays an earlier bar; the t2 copy says v5', async () => {
    const mock = createMock({ engine: 'ennead' });
    const at2 = await evidenceOf(mock, mock.seedRunId, '&bar=2');
    expect(at2.cards.map((c: Json) => c.number)).toEqual([10]);
    expect(at2).toMatchObject({ as_of_bar: 2, independent_events: 0 });
    mock.approveSeed();
    mock.advance(23);
    const end = await evidenceOf(mock, mock.seedRunId);
    expect(end.cards.map((c: Json) => c.number)).toEqual([...Array.from({ length: 28 }, (_, i) => 10 + i)]);
    expect(end.cards.find((c: Json) => c.number === 20).title).toBe('Event continuation v5 scores 18 bp');
    expect(end.cards.find((c: Json) => c.number === 10).facts).toContainEqual(['Allowed strategy', 'Event continuation v5']);
    // the score formula keeps its own version
    expect(end.cards.find((c: Json) => c.number === 20).source_label).toBe('Strategy selector · score formula v3');
    mock.dispose();
  });

  it('an abstained run shows the early cards and the gate card (E-40)', async () => {
    const mock = createMock({ engine: 'ennead' });
    const m = mock.world!.mandates.find((x) => x.env === 'paper')!;
    const r = mock.world!.newRun(m, 'wide-spread-session');
    const ev = await evidenceOf(mock, r.uuid);
    expect(ev.cards.map((c: Json) => c.number)).toEqual([10, 11, 12, 13, 14, 40]);
    mock.dispose();
  });

  it('a Target 2 world replaces the trailing-exit cards with the final target, its fill and the 36.50 receipt', async () => {
    const mock = createMock({ engine: 'ennead', targetFills: true });
    mock.approveSeed();
    mock.advance(23);
    const ev = await evidenceOf(mock, mock.seedRunId);
    expect(ev.cards.map((c: Json) => c.number)).not.toContain(33);
    expect(ev.cards.find((c: Json) => c.number === 34).title).toBe('Target 2 rule fired');
    expect(ev.cards.find((c: Json) => c.number === 35).title).toBe('Fill: sold 15 at $51.18');
    expect(ev.cards.find((c: Json) => c.number === 36).facts).toContainEqual(['Net', '+$35.10']);
    mock.dispose();
  });
});

describe('Market run: vendor-reported news, no issuer wording', () => {
  async function marketRun() {
    const mock = createMock({ engine: 'ennead' });
    const w = mock.world!;
    w.universes[w.bookConnection('paper')!.connection_id] = ['ACME'];
    const r = w.newRun(w.mandates.find((x) => x.env === 'paper')!, '', { symbol: 'ACME' });
    w.advance(r, 10);
    return { mock, r };
  }

  it('News cards are vendor_reported headlines with no body, untrusted, and nothing says issuer or confirmed', async () => {
    const { mock, r } = await marketRun();
    const ev = await evidenceOf(mock, r.uuid);
    expect(ev.run_source).toBe('market');
    expect(ev.as_of_bar).toBe(40);
    const news = ev.cards.filter((c: Json) => c.type === 'News');
    expect(news).toHaveLength(3);
    for (const c of news) expect(c).toMatchObject({ verification: 'vendor_reported', body: '', untrusted: true, source_label: 'Alpaca news' });
    expect(news[0].title).toContain('ACME');
    expect(JSON.stringify(ev)).not.toMatch(/issuer|confirmed|primary source|KITE|Kite Systems/i);
    expect(ev.cards.every((c: Json) => !SYNTHETIC.includes(c.verification))).toBe(true);
    mock.dispose();
  });

  it('the snapshot shifts the crew projections to session minutes; rationale_seqs are the News analyst and the selection', async () => {
    const { mock, r } = await marketRun();
    const s = await get(mock, `/v1/runs/${r.uuid}/snapshot?environment=paper`);
    expect(Math.min(...s.thoughts.map((t: Json) => t.bar))).toBeGreaterThanOrEqual(30);
    expect(s.handoffs.find((h: Json) => h.label === 'Asks for your call').bar).toBe(40);
    expect(s.plan.levels.find((l: Json) => l.kind === 'target2')).toMatchObject({ price: '51.10', from_bar: 40, hit_bar: null });
    const roleOf = (seq: number) => s.events.find((e: Json) => e.seq === seq).display.role;
    expect(s.rationale_seqs.map(roleOf)).toEqual([1, 4]);
    expect(s.decision.proposal.strategy_version).toBe('event-continuation@6');
    mock.dispose();
  });
});

describe('getAttention', () => {
  it('decisions, unprotected shares, paused entries, paused mandates and staged models, with the summary watermark', async () => {
    const mock = createMock({ engine: 'ennead' });
    const w = mock.world!;
    let att = await get(mock, `/v1/accounts/${PAPER}/attention`);
    const summary = await get(mock, `/v1/accounts/${PAPER}/summary`);
    expect(att).toMatchObject({ account_id: PAPER, environment: 'paper', watermark: summary.watermark });
    expect(att.items).toEqual([
      { kind: 'decision', run_id: mock.seedRunId, display_id: 'R-1042', decision_id: w.find(mock.seedRunId).decisionId, symbol: 'KITE', expires_at: '2026-11-20T15:15:00Z', environment: 'paper' },
    ]);
    expect(att.items.filter((i: Json) => i.kind === 'decision')).toHaveLength(summary.pending_approvals);

    mock.approveSeed();
    mock.advance(12);
    w.accounts.paper.paused = true;
    w.mandates[0]!.paused = true;
    w.stage(w.profiles[0], { ...w.profiles[0].published, prompt: 'changed' });
    att = await get(mock, `/v1/accounts/${PAPER}/attention`);
    expect(att.items.map((i: Json) => i.kind)).toEqual(['unprotected', 'entries_paused', 'mandate_paused', 'models_staged']);
    expect(att.items[0]).toMatchObject({ held_qty: 16, confirmed_protective_qty: 0, working_qty: 24, working_limit_price: '50.05' });
    expect(att.items[3]).toEqual({ kind: 'models_staged', staged: 1, environment: 'paper' });
    expect((await get(mock, `/v1/accounts/${PAPER}/summary`)).partial_fill_unprotected).toBe(true);
    mock.dispose();
  });
});
