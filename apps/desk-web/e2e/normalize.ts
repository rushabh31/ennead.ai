/**
 * Pure comparison helpers for the structural parity spec (no Playwright, no DOM). Pinned by
 * 10-normalizer.spec.ts. The browser side (`EXTRACT_ROOTS`) only copies the DOM into plain
 * `RawNode` objects; every decision about what counts as a difference is made here.
 *
 * VOLATILE-VALUE ALLOWLIST (the only values the skeleton comparison ignores; tests/ui-parity/DEVIATIONS.md
 * is for everything else). Each rule rewrites matching text to a placeholder before comparing:
 *   clock   a whole text node `HH:MM ET` (the top bar clock chip)        -> `#clock`
 *   run-id  `R-1042`, `L-2001`                                            -> `#run`
 *   uuid    RFC 4122 ids                                                  -> `#uuid`
 *   stamp   ISO timestamps and `Nov 20, 10:10 AM` style activity times   -> `#time`
 *   money   `$1,234.56`, `-$5.00`, `+$0.84` (server data; off with strictMoney) -> `$#`
 *   strategy-version  `Event continuation v3` / `v5` -> `Event continuation v#` (deviation `strategy-version-label`:
 *           the Target 2 strategy is @5, the reference prints v3; rulings §13)
 *   strategy-version-detail  `Version 3 · research fixture` / `Version 5 · …` (the same row, Strategy library card)
 *   standing-summary  the Challenger line's reference sentence `a stop can fill below its trigger. Sized so the gap case
 *           stays inside your limit.` -> `a stop can fill below its trigger` (deviation `room-call-standing-summary`:
 *           the app prints the server's RoomDissent.summary; rulings §19)
 *   live-locked-reason  `Live trading is locked. Finish live access setup first.` and `Live trading is locked: {step}.`
 *           -> `Live trading is locked #reason` (deviation `live-locked-reason`: the server names the missing step)
 * Attributes: `id`, `for`, `aria-labelledby/controls/describedby/owns`, `aria-valuenow`, `style`,
 * every `data-*` and `class` ordering are not compared (ids are generated, data-* is mechanism,
 * classes are compared as a sorted set). SVG children are opaque: an svg is its tag + viewBox.
 */

export interface RawNode {
  /** lowercase tag */
  t: string;
  /** class list in source order */
  c: string[];
  /** attributes the extractor copied (all of them, minus nothing: filtering is done here) */
  a: Record<string, string>;
  /** child elements and text nodes in order */
  k: (RawNode | string)[];
}

export interface NormalizeOptions {
  strictMoney?: boolean;
}

export const MONTHS = 'Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec';

/** Ordered text rules; documented above. `whole` rules only match a complete text node. */
export const TEXT_RULES: { name: string; re: RegExp; to: string; whole?: boolean; money?: boolean }[] = [
  { name: 'clock', re: /^\d{1,2}:\d{2} ET$/, to: '#clock', whole: true },
  { name: 'uuid', re: /\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/gi, to: '#uuid' },
  { name: 'run-id', re: /\b[RL]-\d{4}\b/g, to: '#run' },
  { name: 'stamp-iso', re: /\b\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d+)?)?Z?\b/g, to: '#time' },
  {
    name: 'stamp-activity',
    re: new RegExp(`\\b(${MONTHS})\\s\\d{1,2},?\\s\\d{1,2}:\\d{2}(\\s?[AP]M)?`, 'g'),
    to: '#time',
  },
  { name: 'strategy-version', re: /\bEvent continuation v[35]\b/g, to: 'Event continuation v#' },
  { name: 'strategy-version-detail', re: /\bVersion [35] · research fixture\b/g, to: 'Version # · research fixture' },
  { name: 'standing-summary', re: /\ba stop can fill below its trigger\. Sized so the gap case stays inside your limit\./g, to: 'a stop can fill below its trigger' },
  { name: 'live-locked-reason', re: /\bLive trading is locked(?:\. Finish live access setup first\.|: [^.]+\.)/g, to: 'Live trading is locked #reason' },
  { name: 'money', re: /[−+-]?\$\d[\d,]*(\.\d+)?/g, to: '$#', money: true },
];

/**
 * The same deviations on the reference PAGE (for the box and screenshot checks): text the reference hard-codes is set to
 * what the mock world serves, so line wrapping matches. Applied by the structure and phone parity specs after
 * `applyOpsToPage`. Each entry names its deviation row.
 */
export const REF_PAGE_TEXT: { id: string; re: string; to: string }[] = [
  // the mock world's RoomDissent.summary
  { id: 'room-call-standing-summary', re: 'a stop can fill below its trigger\\. Sized so the gap case stays inside your limit\\.', to: 'a stop can fill below its trigger' },
  // the mock world's first missing live-access step
  { id: 'live-locked-reason', re: 'Live trading is locked\\. Finish live access setup first\\.', to: 'Live trading is locked: choose a live broker connection.' },
  // the Target 2 strategy is @5 (rulings §13)
  { id: 'strategy-version-label', re: '\\bEvent continuation v3\\b', to: 'Event continuation v5' },
  { id: 'strategy-version-label', re: '\\bVersion 3 · research fixture\\b', to: 'Version 5 · research fixture' },
];

export function normalizeText(raw: string, opts: NormalizeOptions = {}): string {
  let s = raw.replace(/\s+/g, ' ').trim();
  for (const rule of TEXT_RULES) {
    if (rule.money && opts.strictMoney) continue;
    s = rule.whole ? (rule.re.test(s) ? rule.to : s) : s.replace(rule.re, rule.to);
  }
  return s;
}

const DROP_ATTR = new Set([
  'id', 'for', 'style', 'class', 'aria-labelledby', 'aria-controls', 'aria-describedby', 'aria-owns',
  'aria-activedescendant', 'aria-valuenow', 'value', 'checked', 'open', 'hidden-until-found',
]);
/** Attributes with no semantic weight even though they exist in the DOM. */
const KEEP_NAMED = new Set(['role', 'href', 'type', 'disabled', 'title', 'placeholder', 'name', 'tabindex', 'viewbox', 'hidden', 'required', 'min', 'max', 'step', 'maxlength', 'pattern', 'autocomplete', 'scope', 'lang']);

function attrKeep(name: string): boolean {
  if (DROP_ATTR.has(name) || name.startsWith('data-')) return false;
  return name.startsWith('aria-') || KEEP_NAMED.has(name);
}

/** One line per element and per text node, depth-indented. Stable and diff-friendly. */
export function normalizeNode(node: RawNode, opts: NormalizeOptions = {}, depth = 0): string[] {
  const pad = '  '.repeat(depth);
  const classes = [...new Set(node.c)].sort();
  const attrs = Object.entries(node.a)
    .filter(([n]) => attrKeep(n.toLowerCase()))
    .map(([n, v]) => [n.toLowerCase(), normalizeText(v, opts)] as const)
    .sort(([x], [y]) => (x < y ? -1 : x > y ? 1 : 0))
    .map(([n, v]) => (v === '' && n !== 'aria-label' ? n : `${n}="${v}"`));
  const head = node.t + (classes.length ? '.' + classes.join('.') : '') + (attrs.length ? ` [${attrs.join(' ')}]` : '');
  const lines = [pad + head];
  if (node.t === 'svg') return lines; // opaque
  let pendingText = '';
  const flush = () => {
    const t = normalizeText(pendingText, opts);
    if (t) lines.push(pad + '  "' + t + '"');
    pendingText = '';
  };
  for (const kid of node.k) {
    if (typeof kid === 'string') pendingText += kid;
    else {
      flush();
      lines.push(...normalizeNode(kid, opts, depth + 1));
    }
  }
  flush();
  return lines;
}

export function normalizeRoots(roots: Record<string, RawNode | null>, opts: NormalizeOptions = {}): string[] {
  const out: string[] = [];
  for (const name of Object.keys(roots).sort()) {
    out.push(`## ${name}`);
    const node = roots[name];
    out.push(...(node ? normalizeNode(node, opts) : ['(absent)']));
  }
  return out;
}

/** Readable first-difference report between two line lists ('' when equal). */
export function firstDiff(expected: string[], actual: string[], context = 3, max = 6): string {
  if (expected.length === actual.length && expected.every((l, i) => l === actual[i])) return '';
  const diffs: string[] = [];
  let i = 0;
  let j = 0;
  while ((i < expected.length || j < actual.length) && diffs.length < max) {
    if (expected[i] === actual[j]) {
      i++;
      j++;
      continue;
    }
    // resync on the next line both sides share within a window
    let found: [number, number] | null = null;
    for (let d = 1; d <= 40 && !found; d++) {
      for (let x = 0; x <= d; x++) {
        const y = d - x;
        if (i + x < expected.length && j + y < actual.length && expected[i + x] === actual[j + y]) {
          found = [x, y];
          break;
        }
      }
    }
    const [dx, dy] = found ?? [expected.length - i, actual.length - j];
    const ctxStart = Math.max(0, i - context);
    diffs.push(
      [
        `@@ reference line ${i + 1}, app line ${j + 1}`,
        ...expected.slice(ctxStart, i).map((l) => '  ' + l),
        ...expected.slice(i, i + dx).map((l) => '- ' + l),
        ...actual.slice(j, j + dy).map((l) => '+ ' + l),
      ].join('\n'),
    );
    i += dx;
    j += dy;
  }
  return diffs.join('\n');
}

export interface Box {
  x: number;
  y: number;
  w: number;
  h: number;
}
export type Boxes = Record<string, Box | null>;

/** Differences between two landmark box maps. tol = absolute px, relTol = fraction of the reference size. */
export function compareBoxes(expected: Boxes, actual: Boxes, tol = 3, relTol = 0.01): string[] {
  const problems: string[] = [];
  for (const key of Object.keys(expected).sort()) {
    const e = expected[key];
    const a = actual[key] ?? null;
    if (!e && !a) continue;
    if (!e || !a) {
      problems.push(`${key}: ${e ? 'visible in the reference, missing or hidden in the app' : 'hidden in the reference, visible in the app'}`);
      continue;
    }
    const allow = (size: number) => Math.max(tol, size * relTol);
    const parts: string[] = [];
    if (Math.abs(e.x - a.x) > tol) parts.push(`x ${r(e.x)} vs ${r(a.x)}`);
    if (Math.abs(e.y - a.y) > tol) parts.push(`y ${r(e.y)} vs ${r(a.y)}`);
    if (Math.abs(e.w - a.w) > allow(e.w)) parts.push(`width ${r(e.w)} vs ${r(a.w)}`);
    if (Math.abs(e.h - a.h) > allow(e.h)) parts.push(`height ${r(e.h)} vs ${r(a.h)}`);
    if (parts.length) problems.push(`${key}: ${parts.join(', ')}`);
  }
  for (const key of Object.keys(actual)) if (!(key in expected) && actual[key]) problems.push(`${key}: only in the app's landmark list`);
  return problems;
}
const r = (n: number) => Math.round(n * 10) / 10;

/** Selectors of the landmark boxes. `name` -> CSS (first visible match). */
export const LANDMARKS: Record<string, string> = {
  rail: '#nav',
  brand: '#nav .brand',
  'nav-first': '#nav .navlink >> nth=0',
  'nav-last': '#nav .navlink >> nth=-1',
  account: '#nav .acct',
  livestrip: '#livestrip .livestrip',
  top: '.top',
  crumb: '.top .crumb',
  'cmd-button': '.top .cmd',
  topright: '.top .topright',
  'env-switch': '.top .envsw',
  main: '#main',
  'page-head': '#main .pagehead',
  h1: '#main h1',
  'first-card': '#main .card >> nth=0',
  'second-card': '#main .card >> nth=1',
  'locked-banner': '#main .attn-item >> nth=0',
  quicknav: '#quicknav',
  'quicknav-last': '#quicknav > * >> nth=-1',
};

/** Pixel comparison on decoded RGBA; pure so it can be pinned. */
export interface Rgba {
  width: number;
  height: number;
  data: Uint8Array;
}
export function pixelRatio(a: Rgba, b: Rgba, channelTol = 12): { ratio: number; differing: number; sizeMismatch: string } {
  if (a.width !== b.width || a.height !== b.height)
    return { ratio: 1, differing: -1, sizeMismatch: `${a.width}x${a.height} vs ${b.width}x${b.height}` };
  let differing = 0;
  for (let i = 0; i < a.data.length; i += 4) {
    if (
      Math.abs(a.data[i]! - b.data[i]!) > channelTol ||
      Math.abs(a.data[i + 1]! - b.data[i + 1]!) > channelTol ||
      Math.abs(a.data[i + 2]! - b.data[i + 2]!) > channelTol
    )
      differing++;
  }
  return { ratio: differing / (a.width * a.height), differing, sizeMismatch: '' };
}

/* ---------- strategy-score-unscored ---------- */

const UNSCORED_LABEL = 'Observed score';

const textOf = (n: RawNode): string => n.k.map((c) => (typeof c === 'string' ? c : textOf(c))).join('').replace(/\s+/g, ' ').trim();

/** The value cells of every `.row` whose label cell reads "Observed score", in document order. */
function scoreCells(root: RawNode | null, out: RawNode[] = []): RawNode[] {
  if (!root) return out;
  const kids = root.k.filter((c): c is RawNode => typeof c !== 'string');
  if (root.c.includes('row') && kids.length === 2 && textOf(kids[0]!) === UNSCORED_LABEL) out.push(kids[1]!);
  for (const k of kids) scoreCells(k, out);
  return out;
}

/**
 * Deviation `strategy-score-unscored`: where the APP shows "Observed score —" (no scored run of that version yet; the
 * server owns the value), the reference's hard-coded `<span class="mono">18 bp</span>` at the same position becomes
 * "—". Only that one stat, and only where the app has no score: returns the reference roots (a copy) and the indexes
 * changed, for `applyUnscoredToPage`.
 */
export function maskUnscoredScores(
  ref: Record<string, RawNode | null>,
  app: Record<string, RawNode | null>,
): { roots: Record<string, RawNode | null>; indexes: number[] } {
  const copy = JSON.parse(JSON.stringify(ref)) as Record<string, RawNode | null>;
  const indexes: number[] = [];
  let i = 0;
  for (const name of Object.keys(copy).sort()) {
    const refCells = scoreCells(copy[name] ?? null);
    const appCells = scoreCells(app[name] ?? null);
    refCells.forEach((cell, j) => {
      if (appCells[j] && textOf(appCells[j]!) === '—' && textOf(cell) !== '—') {
        cell.k = ['—'];
        indexes.push(i + j);
      }
    });
    i += refCells.length;
  }
  return { roots: copy, indexes };
}

/** Every two-cell `.row` with its label text and parent, in document order. */
function labelledRows(root: RawNode | null, parent: RawNode | null = null, out: { node: RawNode; parent: RawNode; label: string }[] = []) {
  if (!root) return out;
  const kids = root.k.filter((c): c is RawNode => typeof c !== 'string');
  if (parent && root.c.includes('row') && kids.length === 2) out.push({ node: root, parent, label: textOf(kids[0]!) });
  for (const k of kids) labelledRows(k, root, out);
  return out;
}

/** Every `p.muted` node in document order (the strategy card's run note is the card's `p.muted`). */
function mutedParagraphs(root: RawNode | null, out: RawNode[] = []): RawNode[] {
  if (!root) return out;
  if (root.t === 'p' && root.c.includes('muted')) out.push(root);
  for (const k of root.k) if (typeof k !== 'string') mutedParagraphs(k, out);
  return out;
}

/**
 * Deviation `strategy-score-unscored`, the run note: a version's description is the note of its latest scored run, so an
 * unscored version (the app's Observed score is "—") has an empty note and no instrument. Where `unscored` holds and the
 * APP's `p.muted` at the same position is empty, the reference's hard-coded note is blanked; where the app has no
 * Instrument row, the reference's Instrument row is dropped. Nothing else changes; returns a copy.
 */
export function maskUnscoredNotes(
  ref: Record<string, RawNode | null>,
  app: Record<string, RawNode | null>,
  unscored: boolean,
): Record<string, RawNode | null> {
  const copy = JSON.parse(JSON.stringify(ref)) as Record<string, RawNode | null>;
  if (!unscored) return copy;
  for (const name of Object.keys(copy)) {
    const refNotes = mutedParagraphs(copy[name] ?? null);
    const appNotes = mutedParagraphs(app[name] ?? null);
    refNotes.forEach((n, i) => {
      if (appNotes[i] && textOf(appNotes[i]!) === '') n.k = [];
    });
    // the instrument also comes from the latest scored run: absent in the app, so dropped from the reference
    if (!labelledRows(app[name] ?? null).some((r) => r.label === 'Instrument'))
      for (const r of labelledRows(copy[name] ?? null)) if (r.label === 'Instrument') r.parent.k.splice(r.parent.k.indexOf(r.node), 1);
  }
  return copy;
}
