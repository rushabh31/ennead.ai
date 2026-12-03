/**
 * Applies the deviations table (deviations.ts) to the reference's raw skeleton. Pure: no Playwright, no DOM.
 * Pinned by 10-normalizer.spec.ts.
 *
 * `applyDeviations` matches every entry against the ORIGINAL tree, then applies the changes to a copy, and returns
 * the changes as addressable operations (`ops`, a child-index path per root) so the structural spec can make the same
 * change in the reference page before measuring boxes and taking the screenshot.
 */
import type { Deviation } from './deviations';
import { entriesFor } from './deviations';
import type { RawNode } from './normalize';

export type Roots = Record<string, RawNode | null>;

/** Whitespace-collapsed text, the way text nodes are compared. */
export const squash = (s: string) => s.replace(/\s+/g, ' ').trim();

// ---------------------------------------------------------------- selectors
interface Compound {
  tag?: string;
  classes: string[];
  attrs: { name: string; value?: string }[];
}
interface Step {
  compound: Compound;
  /** how this compound relates to the PREVIOUS one: descendant (' ') or child ('>') */
  rel: ' ' | '>';
}

export function parseSelector(selector: string): Step[] {
  const steps: Step[] = [];
  let i = 0;
  let rel: ' ' | '>' = ' ';
  const s = selector.trim();
  if (!s) throw new Error('empty selector');
  while (i < s.length) {
    while (s[i] === ' ') i++;
    if (s[i] === '>') {
      if (!steps.length) throw new Error(`selector "${selector}": starts with a combinator`);
      rel = '>';
      i++;
      continue;
    }
    const c: Compound = { classes: [], attrs: [] };
    const tag = /^[a-zA-Z][a-zA-Z0-9-]*/.exec(s.slice(i));
    if (tag) {
      c.tag = tag[0].toLowerCase();
      i += tag[0].length;
    }
    let any = !!tag;
    while (i < s.length && s[i] !== ' ' && s[i] !== '>') {
      if (s[i] === '.') {
        const m = /^\.([A-Za-z_][\w-]*)/.exec(s.slice(i));
        if (!m) throw new Error(`selector "${selector}": bad class at ${i}`);
        c.classes.push(m[1]!);
        i += m[0].length;
      } else if (s[i] === '[') {
        const end = findBracketEnd(s, i);
        const body = s.slice(i + 1, end);
        const m = /^([\w:-]+)(?:=(?:"([^"]*)"|'([^']*)'|([^\]]*)))?$/.exec(body);
        if (!m) throw new Error(`selector "${selector}": bad attribute "${body}"`);
        const value = m[2] ?? m[3] ?? m[4];
        c.attrs.push({ name: m[1]!.toLowerCase(), ...(value !== undefined ? { value } : {}) });
        i = end + 1;
      } else throw new Error(`selector "${selector}": unsupported syntax at ${i} ("${s[i]}")`);
      any = true;
    }
    if (!any) throw new Error(`selector "${selector}": empty compound at ${i}`);
    steps.push({ compound: c, rel });
    rel = ' ';
  }
  return steps;
}

function findBracketEnd(s: string, from: number): number {
  let quote = '';
  for (let i = from + 1; i < s.length; i++) {
    const ch = s[i]!;
    if (quote) {
      if (ch === quote) quote = '';
    } else if (ch === '"' || ch === "'") quote = ch;
    else if (ch === ']') return i;
  }
  throw new Error(`selector "${s}": unclosed [`);
}

function matchesCompound(n: RawNode, c: Compound): boolean {
  if (c.tag && n.t !== c.tag) return false;
  if (!c.classes.every((k) => n.c.includes(k))) return false;
  return c.attrs.every((a) => {
    const have = Object.entries(n.a).find(([k]) => k.toLowerCase() === a.name);
    if (!have) return false;
    return a.value === undefined || have[1] === a.value;
  });
}

/** `chain` = ancestors from the root down to the node's parent. */
function matchesSteps(n: RawNode, chain: RawNode[], steps: Step[]): boolean {
  const last = steps.length - 1;
  if (!matchesCompound(n, steps[last]!.compound)) return false;
  const up = (idx: number, from: number): boolean => {
    // steps[idx] must match chain[from] (child) or some chain[<=from] (descendant), and so on upwards
    if (idx < 0) return true;
    const rel = steps[idx + 1]!.rel;
    if (rel === '>') return from >= 0 && matchesCompound(chain[from]!, steps[idx]!.compound) && up(idx - 1, from - 1);
    for (let j = from; j >= 0; j--) if (matchesCompound(chain[j]!, steps[idx]!.compound) && up(idx - 1, j - 1)) return true;
    return false;
  };
  return up(last - 1, chain.length - 1);
}

export function textOf(n: RawNode): string {
  return squash(n.k.map((k) => (typeof k === 'string' ? k : textOf(k))).join(' '));
}

// ---------------------------------------------------------------- matching
export type Op =
  | { id: string; op: 'text'; root: string; path: number[]; to: string }
  | { id: string; op: 'attr'; root: string; path: number[]; attr: string; to: string | null }
  | { id: string; op: 'remove'; root: string; path: number[] }
  | { id: string; op: 'hide'; root: string; path: number[] };

interface Hit {
  root: string;
  path: number[];
  /** the node (RawNode) or the text (with its parent and index) */
  node?: RawNode;
  parent?: RawNode;
  index?: number;
}

function walkHits(roots: Roots, visit: (hit: Hit, node: RawNode | string, chain: RawNode[]) => void): void {
  const go = (root: string, n: RawNode, path: number[], chain: RawNode[]) => {
    visit({ root, path, node: n, parent: chain[chain.length - 1], index: path[path.length - 1] }, n, chain);
    n.k.forEach((kid, i) => {
      if (typeof kid === 'string') visit({ root, path: [...path, i], parent: n, index: i }, kid, [...chain, n]);
      else go(root, kid, [...path, i], [...chain, n]);
    });
  };
  for (const [root, n] of Object.entries(roots)) if (n) go(root, n, [], []);
}

export function findHits(roots: Roots, d: Deviation): Hit[] {
  const hits: Hit[] = [];
  if (d.kind === 'text') {
    const want = squash(d.ref);
    walkHits(roots, (hit, node) => {
      if (typeof node === 'string' && squash(node) === want) hits.push(hit);
    });
  } else if (d.kind === 'attr' || d.kind === 'remove' || d.kind === 'app-only') {
    const steps = parseSelector(d.selector);
    walkHits(roots, (hit, node, chain) => {
      if (typeof node === 'string' || !matchesSteps(node, chain, steps)) return;
      if (d.kind === 'remove' && d.hasText !== undefined && textOf(node) !== squash(d.hasText)) return;
      if (d.kind === 'app-only') {
        if (d.textMatches !== undefined && !new RegExp(`^(?:${d.textMatches})$`).test(textOf(node))) return;
        if (d.attr !== undefined) {
          const have = Object.entries(node.a).find(([k]) => k.toLowerCase() === d.attr!.toLowerCase());
          if (!have || !new RegExp(d.strip!).test(have[1])) return;
        }
      }
      if (d.kind === 'attr') {
        const have = Object.entries(node.a).find(([k]) => k.toLowerCase() === d.attr.toLowerCase());
        if (d.ref === null ? have : !have || have[1] !== d.ref) return;
      }
      hits.push(hit);
    });
  }
  return hits;
}

export interface Applied {
  roots: Roots;
  ops: Op[];
  /** entries that matched a different number of places than expected, as readable messages */
  stale: string[];
  /** id -> places matched */
  counts: Record<string, number>;
}

/**
 * Applies the entries that fit (route, env). Behaviour entries are not part of the skeleton. `side` 'ref' (default)
 * applies the reference entries to the reference's roots; 'app' applies the `app-only` entries to the app's roots.
 */
export function applyDeviations(
  roots: Roots,
  table: readonly Deviation[],
  route: string,
  env: 'paper' | 'live',
  side: 'ref' | 'app' = 'ref',
): Applied {
  const copy: Roots = structuredClone(roots);
  const stale: string[] = [];
  const counts: Record<string, number> = {};
  const ops: Op[] = [];
  const removals: { parent: RawNode; node: RawNode }[] = [];
  // match everything against the ORIGINAL tree (paths stay valid), mutate the copy through the same paths
  const at = (root: string, path: number[]): { parent?: RawNode; node: RawNode | string } => {
    let node: RawNode | string = copy[root]!;
    let parent: RawNode | undefined;
    for (const i of path) {
      parent = node as RawNode;
      node = (node as RawNode).k[i]!;
    }
    return { parent, node };
  };
  for (const d of entriesFor(route, env, table, side)) {
    const hits = findHits(roots, d);
    counts[d.id] = hits.length;
    const want = d.count ?? 1;
    if (hits.length !== want)
      stale.push(`deviation "${d.id}" matched ${hits.length} place(s) in the ${side === 'app' ? 'app' : 'reference'}'s ${route}/${env} page, expected ${want}: it is stale or too loose`);
    for (const h of hits) {
      if (d.kind === 'text') {
        const { parent } = at(h.root, h.path);
        parent!.k[h.path[h.path.length - 1]!] = d.app;
        ops.push({ id: d.id, op: 'text', root: h.root, path: h.path, to: d.app });
      } else if (d.kind === 'attr') {
        const { node } = at(h.root, h.path);
        const n = node as RawNode;
        for (const k of Object.keys(n.a)) if (k.toLowerCase() === d.attr.toLowerCase()) delete n.a[k];
        if (d.app !== null) n.a[d.attr] = d.app;
        ops.push({ id: d.id, op: 'attr', root: h.root, path: h.path, attr: d.attr, to: d.app });
      } else if (d.kind === 'remove') {
        const { parent, node } = at(h.root, h.path);
        if (parent) removals.push({ parent, node: node as RawNode });
        ops.push({ id: d.id, op: 'remove', root: h.root, path: h.path });
      } else if (d.kind === 'app-only') {
        const { parent, node } = at(h.root, h.path);
        const n = node as RawNode;
        if (d.attr !== undefined) {
          // skeleton only: an attribute is not drawn, so the app page needs no change for boxes and pixels
          for (const k of Object.keys(n.a)) if (k.toLowerCase() === d.attr.toLowerCase()) n.a[k] = n.a[k]!.replace(new RegExp(d.strip!, 'g'), '');
        } else {
          if (parent) removals.push({ parent, node: n });
          ops.push({ id: d.id, op: 'hide', root: h.root, path: h.path });
        }
      }
    }
  }
  for (const { parent, node } of removals) parent.k = parent.k.filter((k) => k !== node);
  return { roots: copy, ops, stale, counts };
}

// ---------------------------------------------------------------- the page side
/**
 * Runs inside the browser: makes the same changes in the live reference page. Paths address the walk that
 * `captureRoots` (driver.ts) made: element children and text nodes, without script and style.
 */
export function applyOpsInPage({ ops, selectors }: { ops: Op[]; selectors: Record<string, string> }): number {
  const kids = (el: Element): ChildNode[] =>
    [...el.childNodes].filter(
      (n) => n.nodeType === 3 || (n.nodeType === 1 && !['script', 'style'].includes((n as Element).tagName.toLowerCase())),
    );
  const resolve = (root: string, path: number[]): ChildNode | null => {
    let cur: ChildNode | null = document.querySelector(selectors[root]!);
    for (const i of path) {
      if (!cur) return null;
      cur = kids(cur as Element)[i] ?? null;
    }
    return cur;
  };
  const targets = ops.map((o) => ({ o, node: resolve(o.root, o.path) })); // resolve all first, then mutate
  let done = 0;
  for (const { o, node } of targets) {
    if (!node) continue;
    if (o.op === 'text') node.nodeValue = o.to;
    else if (o.op === 'hide') (node as HTMLElement).style.setProperty('display', 'none', 'important');
    else if (o.op === 'attr') {
      const el = node as Element;
      if (o.to === null) el.removeAttribute(o.attr);
      else el.setAttribute(o.attr, o.to);
    } else (node as Element).remove();
    done++;
  }
  return done;
}

// ---------------------------------------------------------------- validation
export function validateDeviations(table: readonly Deviation[], routes: readonly string[]): string[] {
  const problems: string[] = [];
  const seen = new Set<string>();
  for (const d of table) {
    const p = (m: string) => problems.push(`${d.id || '(no id)'}: ${m}`);
    if (!/^[a-z0-9]+(-[a-z0-9]+)*$/.test(d.id)) p('id must be kebab-case');
    if (seen.has(d.id)) p('duplicate id');
    seen.add(d.id);
    if (!d.reason || d.reason.trim().length < 10) p('a reason is required');
    if (d.routes !== 'all') {
      if (!d.routes.length) p('no routes');
      for (const r of d.routes) if (!routes.includes(r)) p(`unknown route "${r}"`);
    }
    if (!['paper', 'live', 'both'].includes(d.book)) p('book must be paper, live or both');
    if (d.count !== undefined && (!Number.isInteger(d.count) || d.count < 1)) p('count must be a positive integer');
    if (d.kind === 'text') {
      if (!squash(d.ref)) p('ref text is empty');
      if (squash(d.ref) === squash(d.app)) p('ref and app text are equal');
    } else if (d.kind === 'attr' || d.kind === 'remove' || d.kind === 'app-only') {
      try {
        parseSelector(d.selector);
      } catch (e) {
        p((e as Error).message);
      }
      if (d.kind === 'app-only') {
        if ((d.attr === undefined) !== (d.strip === undefined)) p('attr and strip go together');
        for (const re of [d.textMatches, d.strip])
          if (re !== undefined)
            try {
              if (new RegExp(`^(?:${re})$`).test('')) p(`regex /${re}/ matches the empty string`);
            } catch (e) {
              p((e as Error).message);
            }
      }
      if (d.kind === 'attr') {
        if (!d.attr) p('attr is empty');
        if (d.ref === d.app) p('ref and app attribute values are equal');
      }
    } else if (d.kind === 'behaviour') {
      if (!d.where || !d.ref) p('behaviour needs where and ref');
      if (d.app !== null && d.app === d.ref) p('ref and app are equal');
    } else p('unknown kind');
  }
  return problems;
}
