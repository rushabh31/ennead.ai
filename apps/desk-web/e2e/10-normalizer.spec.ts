/** Pins the pure comparison helpers. No browser, no servers. */
import { expect, test } from '@playwright/test';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { DESK_STATES, DESK_STATE_RUN, applyOpsToPage, buildState, captureRoots } from './driver';
import { applyDeviations, findHits, parseSelector, validateDeviations } from './deviate';
import { DEVIATIONS, entriesFor, renderDeviationsMarkdown, type Deviation } from './deviations';
import { ROOT, ROUTES } from './env';
import { compareBoxes, firstDiff, maskUnscoredNotes, maskUnscoredScores, normalizeNode, normalizeRoots, normalizeText, pixelRatio, type RawNode } from './normalize';

const el = (t: string, c: string[] = [], a: Record<string, string> = {}, k: (RawNode | string)[] = []): RawNode => ({ t, c, a, k });

test.describe('[normalizer]', () => {
  test('text: the allowlisted volatile values are rewritten, nothing else', () => {
    expect(normalizeText('  10:12 ET ')).toBe('#clock');
    expect(normalizeText('Last evaluation 10:08 ET')).toBe('Last evaluation 10:08 ET'); // static copy, not the clock chip
    expect(normalizeText('R-1042 · KITE')).toBe('#run · KITE');
    expect(normalizeText('L-2001')).toBe('#run');
    expect(normalizeText('Nov 20, 10:10 AM')).toBe('#time');
    expect(normalizeText('Nov 20, 10:10')).toBe('#time');
    expect(normalizeText('2026-11-20T15:10:00Z')).toBe('#time');
    expect(normalizeText('id 3f2b8c1e-1111-4222-8333-444455556666')).toBe('id #uuid');
    expect(normalizeText('Net −$12.34 on $2,001.20 and +$0.84')).toBe('Net $# on $# and $#');
    expect(normalizeText('5 bp spread, 40 shares')).toBe('5 bp spread, 40 shares');
    // 'strategy-version-label' (rulings §13): the reference's v3 and the app's v5 compare equal; nothing else does
    expect(normalizeText('KITE · Event continuation v3')).toBe(normalizeText('KITE · Event continuation v5'));
    expect(normalizeText('Event continuation v4')).toBe('Event continuation v4');
    expect(normalizeText('Version 3 · research fixture')).toBe(normalizeText('Version 5 · research fixture'));
    expect(normalizeText('Range breakout v2')).toBe('Range breakout v2');
    // 'room-call-standing-summary' (rulings §19): the reference's long Challenger sentence equals the server summary
    expect(normalizeText('a stop can fill below its trigger. Sized so the gap case stays inside your limit.')).toBe(
      normalizeText('a stop can fill below its trigger'),
    );
    expect(normalizeText('a stop can fill well below its trigger.')).toBe('a stop can fill well below its trigger.');
    // 'live-locked-reason': the reference's fixed sentence and the server's named step compare equal
    expect(normalizeText('Live trading is locked. Finish live access setup first.')).toBe(
      normalizeText('Live trading is locked: choose a live broker connection.'),
    );
    expect(normalizeText('Live trading is locked')).toBe('Live trading is locked'); // the banner heading alone is untouched
    expect(normalizeText('A\n   b\t c')).toBe('A b c');
  });

  test('text: strictMoney keeps amounts', () => {
    expect(normalizeText('Cash $2,003.00', { strictMoney: true })).toBe('Cash $2,003.00');
  });

  test('node: class order, ids, data-*, style and svg internals do not matter; roles, aria, copy and hrefs do', () => {
    const a = el('div', ['b', 'a'], { id: 'x1', 'data-do': 'theme', style: 'color:red', role: 'group', 'aria-label': 'Environment' }, [
      el('button', ['btn'], { type: 'button', 'aria-pressed': 'true' }, ['Paper']),
      el('svg', [], { viewBox: '0 0 24 24' }, [el('path', [], { d: 'M1 1' })]),
    ]);
    const b = el('div', ['a', 'b'], { id: 'zzz', 'data-arg': '9', role: 'group', 'aria-label': 'Environment' }, [
      el('button', ['btn'], { type: 'button', 'aria-pressed': 'true' }, ['Paper']),
      el('svg', [], { viewBox: '0 0 24 24' }, [el('path', [], { d: 'M2 2' }), el('circle')]),
    ]);
    expect(normalizeNode(a)).toEqual(normalizeNode(b));
    expect(normalizeNode(a)).toEqual([
      'div.a.b [aria-label="Environment" role="group"]',
      '  button.btn [aria-pressed="true" type="button"]',
      '    "Paper"',
      '  svg [viewbox="0 0 24 24"]',
    ]);
    const changed = el('div', ['a', 'b'], { role: 'group', 'aria-label': 'Environment' }, [
      el('button', ['btn'], { type: 'button', 'aria-pressed': 'false' }, ['Paper']),
      el('svg', [], { viewBox: '0 0 24 24' }),
    ]);
    expect(normalizeNode(a)).not.toEqual(normalizeNode(changed));
  });

  test('node: text between children keeps its place, whitespace-only text is dropped', () => {
    const n = el('p', [], {}, ['Hello ', el('b', [], {}, ['world']), '  ', '!']);
    expect(normalizeNode(n)).toEqual(['p', '  "Hello"', '  b', '    "world"', '  "!"']);
  });

  test('roots: absent root is reported, order is by name', () => {
    expect(normalizeRoots({ top: null, main: el('main') })).toEqual(['## main', 'main', '## top', '(absent)']);
  });

  test('firstDiff: empty when equal, shows - / + lines when not', () => {
    expect(firstDiff(['a', 'b'], ['a', 'b'])).toBe('');
    const d = firstDiff(['a', 'b', 'c'], ['a', 'X', 'c']);
    expect(d).toContain('- b');
    expect(d).toContain('+ X');
    expect(firstDiff(['a'], ['a', 'b'])).toContain('+ b');
  });

  test('boxes: tolerance, hidden and extra landmarks', () => {
    const e = { top: { x: 0, y: 0, w: 1000, h: 60 }, quicknav: null, h1: { x: 10, y: 80, w: 300, h: 40 } };
    expect(compareBoxes(e, { ...e, top: { x: 2, y: 2, w: 1004, h: 62 } })).toEqual([]);
    expect(compareBoxes(e, { ...e, top: { x: 0, y: 0, w: 1000, h: 70 } })).toEqual(['top: height 60 vs 70']);
    expect(compareBoxes(e, { ...e, quicknav: { x: 0, y: 0, w: 1, h: 1 } })[0]).toContain('hidden in the reference');
    expect(compareBoxes(e, { top: e.top, quicknav: null, h1: null })[0]).toContain('missing or hidden in the app');
    expect(compareBoxes(e, { ...e, extra: null } as never)).toEqual([]);
    expect(compareBoxes(e, { ...e, extra: { x: 0, y: 0, w: 1, h: 1 } } as never)).toEqual(["extra: only in the app's landmark list"]);
  });

  test('pixels: ratio, colour tolerance, size mismatch', () => {
    const img = (v: number, w = 4, h = 1) => ({ width: w, height: h, data: new Uint8Array(w * h * 4).fill(v) });
    expect(pixelRatio(img(10), img(10)).ratio).toBe(0);
    expect(pixelRatio(img(10), img(20)).ratio).toBe(0); // within the anti-aliasing tolerance
    expect(pixelRatio(img(10), img(40)).ratio).toBe(1);
    const a = img(0);
    const b = img(0);
    b.data.set([255, 255, 255, 255], 4);
    expect(pixelRatio(a, b).ratio).toBe(0.25);
    expect(pixelRatio(img(0), img(0, 4, 2)).sizeMismatch).toBe('4x1 vs 4x2');
  });

  test('state builder: theme, live swap, armed, run status (shape from initial())', () => {
    const initial = {
      theme: 'light', env: 'paper', runs: [{ id: 'R-1042', status: 'Review ready' }], mandates: [{ id: 'm1' }],
      other: { runs: [{ id: 'L-2001', status: 'Review ready' }], mandates: [{ id: 'lm1' }] },
      live: { armed: false, broker: '', limitsOk: false, authority: '' },
    };
    const live = buildState(initial, { env: 'live', theme: 'dark', armed: true });
    expect(live.env).toBe('live');
    expect(live.theme).toBe('dark');
    expect(live.runs[0].id).toBe('L-2001');
    expect(live.other.runs[0].id).toBe('R-1042');
    expect(live.live.armed).toBe(true);
    expect(live.live.broker).toBe('Alpaca');
    const closed = buildState(initial, { paperRun: 'Closed' });
    expect(closed.runs[0]).toMatchObject({ status: 'Closed', bar: 23, answer: 'approve' });
    expect(initial.runs[0].status).toBe('Review ready'); // input untouched
    expect(buildState(initial, { paperRun: 'Declined' }).runs[0]).toMatchObject({ status: 'Declined', answer: 'decline' });
  });

  test("deviation 'seed-paper-book-review': a seeded reference opens on the app's seeded paper book, in either env", () => {
    // the three things Ennead_10's initial() changed from Ennead_8 (reference lines 744-746)
    const v10 = {
      v: 3, theme: 'light', env: 'paper',
      mandates: [{ id: 'm1', authority: 'Automatic execution' }],
      runs: [{ id: 'R-1042', mandate: 'm1', status: 'Researching', bar: 0, created: '2026-11-20T15:00:00Z', auto: true }],
      activity: [{ time: '2026-11-20T15:00:00Z', message: 'R-1042 · Research started under the mandate', kind: 'Research' }],
      other: { runs: [{ id: 'L-2001', status: 'Review ready' }], mandates: [{ id: 'lm1', authority: 'Review every proposal' }] },
      live: { armed: false },
    };
    const want = { status: 'Review ready', bar: 10, auto: false, created: '2026-11-20T15:10:00Z' };
    const paper = buildState(v10, {});
    expect(paper.mandates[0].authority).toBe('Review every proposal');
    expect(paper.runs[0]).toMatchObject(want);
    expect(paper.activity[0]).toMatchObject({ time: '2026-11-20T15:10:00Z', message: 'R-1042 · KITE proposal ready for review' });
    const live = buildState(v10, { env: 'live' });
    expect(live.runs[0].id).toBe('L-2001');
    expect(live.other.runs[0]).toMatchObject(want);
    expect(live.other.mandates[0].authority).toBe('Review every proposal');
    // opt out: the reference's own autonomous book
    const auto = buildState(v10, { paperAuto: true });
    expect(auto.mandates[0].authority).toBe('Automatic execution');
    expect(auto.runs[0]).toMatchObject({ status: 'Researching', bar: 0, auto: true });
    expect(v10.runs[0].status).toBe('Researching'); // input untouched
    // the Desk states of the autonomous panel: the reference's own automatic book, moved as its own tick moves it
    const run = (desk: (typeof DESK_STATES)[number]) => buildState(v10, { desk });
    expect(DESK_STATES).toEqual(['researching', 'cleared', 'accepted', 'managing', 'closed', 'abstained', 'declined']);
    for (const desk of DESK_STATES) expect(run(desk).runs[0]).toMatchObject(DESK_STATE_RUN[desk]);
    expect(run('researching')).toEqual(auto);
    expect(run('cleared').runs[0]).toMatchObject({ status: 'Researching', bar: 10, auto: true });
    expect(run('accepted').runs[0]).toMatchObject({ status: 'Accepted', bar: 11, auto: true });
    expect(run('managing').runs[0]).toMatchObject({ status: 'Open', bar: 13, auto: true });
    expect(run('managing').runs[0].answer).toBeUndefined(); // an automatic run is never answered
    expect(run('closed').runs[0]).toMatchObject({ status: 'Closed', bar: 23 });
    expect(run('abstained').runs[0]).toMatchObject({ status: 'Abstained', bar: 6, reason: 'Spread of 24 bp exceeds the 15 bp ceiling.' });
    for (const desk of ['researching', 'cleared', 'accepted', 'managing', 'closed', 'abstained'] as const) expect(run(desk).mandates[0].authority).toBe('Automatic execution');
    expect(run('declined').mandates[0].authority).toBe('Review every proposal');
    expect(run('declined').runs[0]).toMatchObject({ status: 'Declined', bar: 10, auto: false, answer: 'decline' });
    // the live book's run, for the live authority control
    const declinedLive = buildState(v10, { env: 'live', liveRun: 'Declined' });
    expect(declinedLive.runs[0]).toMatchObject({ id: 'L-2001', status: 'Declined', answer: 'decline' });
    expect(declinedLive.other.runs[0]).toMatchObject(want);
  });
});

/** The deviations mechanism (e2e/deviate.ts, e2e/deviations.ts). */
test.describe('[deviations]', () => {
  const tree = () =>
    ({
      main: el('main', [], {}, [
        el('p', ['sub'], {}, ['  Preferences   for this\n browser workspace. ']),
        el('div', ['row'], {}, [el('div', [], {}, ['Data store']), el('div', [], {}, ['This browser'])]),
        el('div', ['actions'], {}, [
          el('a', ['btn'], { href: '#audit' }, ['Activity log']),
          el('button', ['btn', 'danger'], { type: 'button' }, ['Reset workspace']),
          el('button', ['btn', 'danger'], { type: 'button' }, ['Other danger']),
        ]),
        el('div', [], {}, [
          el('button', ['switch'], { role: 'switch', 'aria-label': 'Live authority expires', 'aria-checked': 'true' }),
          el('button', ['switch'], { role: 'switch', 'aria-label': 'Other', 'aria-checked': 'true' }),
        ]),
        el('div', ['rr'], { role: 'img', 'aria-label': 'Planned loss 24 dollars 80' }),
      ]),
      top: el('div', ['top']),
    }) as Record<string, RawNode | null>;
  const base = { routes: ['settings'], book: 'both' as const, reason: 'a long enough reason' };
  const text: Deviation = { ...base, id: 't', kind: 'text', ref: 'Preferences for this browser workspace.', app: 'Preferences for this workspace.' };
  const remove: Deviation = { ...base, id: 'r', kind: 'remove', selector: 'button.btn.danger', hasText: 'Reset workspace' };
  const attr: Deviation = { ...base, id: 'a', kind: 'attr', selector: 'button.switch[aria-label="Live authority expires"]', attr: 'disabled', ref: null, app: '' };
  const label: Deviation = { ...base, id: 'l', kind: 'attr', selector: 'div.rr', attr: 'aria-label', ref: 'Planned loss 24 dollars 80', app: 'Planned loss $24.80' };

  test('selectors: tag, classes, attributes with spaces, descendant and child combinators', () => {
    expect(parseSelector('button.switch[aria-label="A b c"][disabled] > i')).toHaveLength(2);
    expect(() => parseSelector('')).toThrow();
    expect(() => parseSelector('div:nth-child(2)')).toThrow(/unsupported/);
    expect(() => parseSelector('div[a="b')).toThrow(/unclosed/);
    const t = tree();
    expect(findHits(t, { ...remove, selector: 'main .actions > button.danger', hasText: undefined })).toHaveLength(2);
    expect(findHits(t, { ...remove, selector: 'main > button.danger', hasText: undefined })).toHaveLength(0);
    expect(findHits(t, { ...remove, selector: 'div.row div', hasText: 'This browser' })).toHaveLength(1);
  });

  test('text: exact text node only (whitespace collapsed); a longer text does not match', () => {
    expect(findHits(tree(), text)).toHaveLength(1);
    expect(findHits(tree(), { ...text, ref: 'Preferences for this browser' })).toHaveLength(0);
  });

  test('apply: text, attribute and removal change the copy, never the input; other routes and books are untouched', () => {
    const t = tree();
    const before = JSON.stringify(t);
    const table = [text, remove, attr, label];
    const out = applyDeviations(t, table, 'settings', 'paper');
    expect(out.stale).toEqual([]);
    expect(JSON.stringify(t)).toBe(before);
    const lines = normalizeRoots(out.roots).join('\n');
    expect(lines).toContain('"Preferences for this workspace."');
    expect(lines).not.toContain('Reset workspace');
    expect(lines).toContain('Other danger');
    expect(lines).toContain('button.switch [aria-checked="true" aria-label="Live authority expires" disabled');
    expect(lines).toContain('aria-label="Planned loss $#"');
    expect(out.ops.map((o) => o.op).sort()).toEqual(['attr', 'attr', 'remove', 'text']);
    // wrong route: nothing is applied and nothing is stale
    const other = applyDeviations(t, table, 'guard', 'paper');
    expect(other.ops).toEqual([]);
    expect(other.stale).toEqual([]);
    // book filter
    expect(entriesFor('settings', 'live', [{ ...text, book: 'paper' }, remove])).toEqual([remove]);
    expect(entriesFor('anything', 'paper', [{ ...text, routes: 'all' }])).toHaveLength(1);
    // behaviour entries are not part of the skeleton
    const beh: Deviation = { ...base, id: 'b', kind: 'behaviour', where: 'dialog', ref: 'x', app: null };
    expect(entriesFor('settings', 'paper', [beh])).toEqual([]);
  });

  test('stale: an entry that matches nothing, or more than its count, is reported', () => {
    const t = tree();
    const none = applyDeviations(t, [{ ...text, ref: 'No such sentence.' }], 'settings', 'paper');
    expect(none.stale).toEqual([expect.stringContaining('matched 0 place(s)')]);
    const many = applyDeviations(t, [{ ...remove, hasText: undefined }], 'settings', 'paper');
    expect(many.stale).toEqual([expect.stringContaining('matched 2 place(s)')]);
    expect(applyDeviations(t, [{ ...remove, hasText: undefined, count: 2 }], 'settings', 'paper').stale).toEqual([]);
    // the attribute value must be the reference's current one, and "absent" must really be absent
    expect(applyDeviations(t, [{ ...label, ref: 'Something else' }], 'settings', 'paper').stale).toHaveLength(1);
    expect(applyDeviations(t, [{ ...label, ref: null }], 'settings', 'paper').stale).toHaveLength(1);
  });

  test('app-only: drops the element, or strips text from an attribute, on the app side only; counted like the others', () => {
    const app = () =>
      ({
        main: el('main', [], {}, [
          el('div', ['tvchart'], { role: 'group', 'aria-label': 'KITE candles. Last $1.00. Strategy Event continuation v5. Closed by time limit at 10:30 ET. Market P&L $2.00.' }, [
            el('div', ['mk', 'ov', 'k-plan', 'plain', 'mk-v1'], {}, ['Plan v1 · 10:10']),
            el('div', ['mk', 'ov', 'k-plan', 'plain', 'mk-v1'], {}, ['Event continuation v5 · predicted levels']),
          ]),
        ]),
      }) as Record<string, RawNode | null>;
    const b = { routes: ['room'], book: 'both' as const, reason: 'a long enough reason' };
    const drop: Deviation = { ...b, id: 'd', kind: 'app-only', selector: 'div.mk.ov.k-plan.plain.mk-v1', textMatches: '.+ · predicted levels' };
    const strip: Deviation = {
      ...b, id: 's', kind: 'app-only', selector: 'div.tvchart', attr: 'aria-label', strip: 'Strategy .+?\\.(?: |$)|Closed by .+? ET\\.(?: |$)',
    };
    const t = app();
    const before = JSON.stringify(t);
    const out = applyDeviations(t, [drop, strip], 'room', 'paper', 'app');
    expect(out.stale).toEqual([]);
    expect(JSON.stringify(t)).toBe(before);
    const lines = normalizeRoots(out.roots).join('\n');
    expect(lines).not.toContain('predicted levels');
    expect(lines).toContain('"Plan v1 · 10:10"'); // the reference's own marker with the same classes stays
    expect(lines).toContain('aria-label="KITE candles. Last $#. Market P&L $#."');
    expect(out.ops).toEqual([{ id: 'd', op: 'hide', root: 'main', path: [0, 1] }]); // the attribute needs no page op
    // reference side ignores app-only rows; app side ignores the others
    expect(applyDeviations(t, [drop, strip], 'room', 'paper').ops).toEqual([]);
    expect(entriesFor('settings', 'paper', [text, drop], 'app')).toEqual([]);
    expect(entriesFor('room', 'paper', [{ ...text, routes: ['room'] }, drop], 'app')).toEqual([drop]);
    // stale: no label, or an aria-label without the appended sentences
    const bare = { main: el('main', [], {}, [el('div', ['tvchart'], { 'aria-label': 'KITE candles. Last $1.00.' })]) };
    expect(applyDeviations(bare, [drop, strip], 'room', 'paper', 'app').stale).toEqual([
      expect.stringContaining('"d" matched 0 place(s) in the app'),
      expect.stringContaining('"s" matched 0 place(s) in the app'),
    ]);
    // validation
    expect(validateDeviations([drop, strip], ROUTES)).toEqual([]);
    const bad = validateDeviations([{ ...strip, id: 'x', strip: undefined }, { ...drop, id: 'y', textMatches: '.*' }, { ...drop, id: 'z', textMatches: '(' }], ROUTES);
    expect(bad.join('\n')).toMatch(/attr and strip go together/);
    expect(bad.join('\n')).toMatch(/matches the empty string/);
    expect(bad.join('\n')).toMatch(/Invalid regular expression/);
  });

  test('table: ids unique, routes real, selectors parse, replacements differ, reasons given', () => {
    expect(validateDeviations(DEVIATIONS, ROUTES)).toEqual([]);
    const bad = validateDeviations(
      [
        { ...text, id: 'x' },
        { ...text, id: 'x', routes: ['nowhere'], app: text.ref },
        { ...remove, id: 'Bad Id', selector: 'a:hover', reason: '' },
        { ...attr, id: 'same', ref: null, app: null },
      ],
      ROUTES,
    );
    expect(bad.join('\n')).toMatch(/duplicate id/);
    expect(bad.join('\n')).toMatch(/unknown route "nowhere"/);
    expect(bad.join('\n')).toMatch(/ref and app text are equal/);
    expect(bad.join('\n')).toMatch(/kebab-case/);
    expect(bad.join('\n')).toMatch(/reason is required/);
    expect(bad.join('\n')).toMatch(/unsupported/);
    expect(bad.join('\n')).toMatch(/attribute values are equal/);
  });

  test("'strategy-score-unscored': only the Observed score stat, only where the app has no score", () => {
    const n = (t: string, c: string[], k: (RawNode | string)[]): RawNode => ({ t, c, a: {}, k });
    const row = (label: string, value: RawNode | string) => n('div', ['row'], [n('div', [], [label]), n('div', [], [value])]);
    const ref = { main: n('main', [], [row('Observed score', n('span', ['mono'], ['18 bp'])), row('Observed score', n('span', ['mono'], ['6 bp'])), row('Net edge', '$7.20')]) };
    const app = { main: n('main', [], [row('Observed score', '—'), row('Observed score', n('span', ['mono'], ['6 bp'])), row('Net edge', '—')]) };
    const out = maskUnscoredScores(ref, app);
    expect(out.indexes).toEqual([0]);
    const lines = normalizeRoots(out.roots).join('\n');
    expect(lines).not.toContain('"18 bp"');
    expect(lines).toContain('"6 bp"'); // a scored version keeps its value
    expect(lines).toContain('"$#"'); // other stats are untouched (Net edge keeps the reference value)
    expect(normalizeRoots(ref).join('\n')).toContain('"18 bp"'); // the input is not mutated
  });

  test("'strategy-score-unscored': the empty run note of an unscored version", () => {
    const n = (t: string, c: string[], k: (RawNode | string)[]): RawNode => ({ t, c, a: {}, k });
    const row = (l: string, v: string) => n('div', ['row'], [n('div', [], [l]), n('div', [], [v])]);
    const card = (note: string, instrument = false) => ({
      dialog: n('dialog', [], [n('p', ['muted'], note ? [note] : []), ...(instrument ? [row('Instrument', 'KITE')] : []), row('Inputs', 'news')]),
    });
    const ref = card('Event-driven continuation after a confirmed release.', true);
    // the app's note is empty and its score is "—": only the note is blanked
    const masked = maskUnscoredNotes(ref, card(''), true);
    expect(normalizeRoots(masked)).toEqual(normalizeRoots(card('')));
    expect(normalizeRoots(masked).join('\n')).toContain('"Inputs"');
    // a scored version, or an app note that is not empty, keeps the reference note
    expect(normalizeRoots(maskUnscoredNotes(ref, card(''), false))).toEqual(normalizeRoots(ref));
    expect(normalizeRoots(maskUnscoredNotes(ref, card('Some note.', true), true))).toEqual(normalizeRoots(ref));
    // the instrument row stays when the app shows one
    expect(normalizeRoots(maskUnscoredNotes(ref, card('', true), true))).toEqual(normalizeRoots(card('', true)));
    expect(normalizeRoots(ref).join('\n')).toContain('confirmed release'); // the input is not mutated
  });

  test('DEVIATIONS.md is the rendering of the table', () => {
    const md = readFileSync(resolve(ROOT, 'tests/ui-parity/DEVIATIONS.md'), 'utf8');
    expect(md, 'run: node tests/ui-parity/gen-deviations.mjs').toBe(renderDeviationsMarkdown());
    for (const d of DEVIATIONS) expect(md).toContain('| ' + d.id + ' |');
  });

  test('every behaviour row is exercised by a flow or its covering test (a stale behaviour row cannot linger)', () => {
    // the flow specs: 30-flows (shell and shared), 31-desk (B), 32-plan and 33-room (C), whichever exist
    const dir = resolve(ROOT, 'apps/desk-web/e2e');
    const flows = readdirSync(dir)
      .filter((f) => /^3\d-.*\.spec\.ts$/.test(f))
      .map((f) => readFileSync(resolve(dir, f), 'utf8'))
      .join('\n');
    for (const d of DEVIATIONS) {
      if (d.kind !== 'behaviour') continue;
      if (d.covered) {
        const path = resolve(ROOT, d.covered);
        expect(existsSync(path), `${d.id}: covering test ${d.covered} does not exist`).toBe(true);
        expect(readFileSync(path, 'utf8'), `${d.covered} does not mention '${d.id}'`).toContain(d.id);
      } else expect(flows, `no flow in e2e/3x-*.spec.ts mentions '${d.id}'`).toContain(`'${d.id}'`);
    }
  });

  test('page: the recorded paths address the same nodes in the browser (text, attribute, removal)', async ({ page }) => {
    await page.setContent(
      '<div id="main"><p class="sub"> Preferences for this browser workspace. </p><!-- c --><script>1</script>' +
        '<div class="actions"><button class="btn danger">Reset workspace</button></div>' +
        '<button class="switch" role="switch" aria-label="Live authority expires"></button></div>',
    );
    const roots = await captureRoots(page);
    const out = applyDeviations(roots, [text, remove, attr], 'settings', 'paper');
    expect(out.stale).toEqual([]);
    expect(await applyOpsToPage(page, out.ops)).toBe(3);
    const after = await captureRoots(page);
    expect(normalizeRoots(after)).toEqual(normalizeRoots(out.roots));
    expect(await page.locator('#main .danger').count()).toBe(0);
    expect(await page.locator('button.switch').getAttribute('disabled')).toBe('');
  });

  test('page: an app-only element is hidden (display:none), not removed', async ({ page }) => {
    await page.setContent('<div id="main"><div class="tvchart"><div class="mk ov k-plan plain mk-v1">S · predicted levels</div></div></div>');
    const drop: Deviation = { id: 'd', routes: ['room'], book: 'both', reason: 'a long enough reason', kind: 'app-only', selector: 'div.mk-v1', textMatches: '.+ · predicted levels' };
    const out = applyDeviations(await captureRoots(page), [drop], 'room', 'paper', 'app');
    expect(await applyOpsToPage(page, out.ops)).toBe(1);
    await expect(page.locator('.mk-v1')).toBeHidden();
    expect(await page.locator('.mk-v1').count()).toBe(1);
  });
});
