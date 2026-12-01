/**
 * Ask the desk: the deterministic intent router (mock `askAnswer`, its 14 tests in the mock's order).
 *
 * Pure and synchronous. It reads nothing: the caller passes the current run's symbol and the candidate list. Prices are
 * kept as the matched substring, never parsed into a number (money is Decimal everywhere).
 */
import { names, type RouteKey } from '../../routes';

export type IntentKind =
  | 'planEdit'
  | 'skip'
  | 'news'
  | 'worst'
  | 'needs'
  | 'cost'
  | 'challenger'
  | 'strategy'
  | 'pnl'
  | 'flatten'
  | 'pause'
  | 'refuse'
  | 'screens'
  | 'help';

export interface Intent {
  kind: IntentKind;
  /** planEdit: which level the question moves */
  planKind?: 'stop' | 't2';
  /** planEdit: the matched price substring (e.g. "49.6"); never a number */
  price?: string;
  /** skip: the candidate's symbol */
  sym?: string;
  /** screens: the matching routes, in `names` order */
  screens?: RouteKey[];
}

export interface AskContext {
  /** the current run's symbol; '' or undefined when there is no run */
  symbol?: string | null;
  /** the latest opportunity candidates (symbol and display name) */
  candidates?: readonly { sym: string; name: string }[] | null;
}

/** The candidate a question names: its symbol, or the first word of its name, occurs in the question. */
function candidateIn(t: string, candidates: AskContext['candidates']) {
  return (candidates ?? []).find(
    (c) => t.includes(c.sym.toLowerCase()) || t.includes((c.name.split(' ')[0] ?? '').toLowerCase() || '\u0000'),
  );
}

export function routeAsk(q: string, ctx: AskContext = {}): Intent {
  const t = q.toLowerCase();
  const sym = (ctx.symbol ?? '').toLowerCase();
  const c = candidateIn(t, ctx.candidates);
  const num = t.match(/(\d{2}(?:\.\d{1,2})?)/)?.[1];

  if (/(stop|target)/.test(t) && /(move|set|tighten|raise|lower|change|put)/.test(t) && num)
    return { kind: 'planEdit', planKind: /target/.test(t) ? 't2' : 'stop', price: num };
  if (c && /(skip|pass|why|reject|not)/.test(t) && c.sym.toLowerCase() !== sym) return { kind: 'skip', sym: c.sym };
  if (/news|headline|evidence|proof|source|justif|release/.test(t)) return { kind: 'news' };
  if (/worst|at risk|downside|lose|exposure|risk/.test(t)) return { kind: 'worst' };
  if (/need|waiting|todo|queue|pending|decision/.test(t)) return { kind: 'needs' };
  if (/spen|cost|model|token|budget|expens/.test(t)) return { kind: 'cost' };
  if (/challeng|dissent|disagree|object/.test(t)) return { kind: 'challenger' };
  // the mock tests the hardcoded `kite`; the app tests the current run's symbol, and never an empty one
  if (/why|strategy|runner/.test(t) || (sym !== '' && t.includes(sym))) return { kind: 'strategy' };
  if (/p&l|pnl|profit|how am i|performance|equity|doing/.test(t)) return { kind: 'pnl' };
  if (/flatten|sell everything|close (the |my )?position/.test(t)) return { kind: 'flatten' };
  if (/pause|stop trading|halt/.test(t)) return { kind: 'pause' };
  if (/approve|decline|buy|send/.test(t)) return { kind: 'refuse' };
  const screens = (Object.entries(names) as [RouteKey, string][])
    .filter(([, v]) => t.length > 2 && v.toLowerCase().includes(t))
    .map(([k]) => k);
  if (screens.length) return { kind: 'screens', screens };
  return { kind: 'help' };
}
