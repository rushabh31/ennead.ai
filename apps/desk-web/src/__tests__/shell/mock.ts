/**
 * The reference mock's own markup helpers, copied verbatim from docs/design/ennead-reference.html
 * (JS lines 545-665), parameterised on theme/env instead of the mock's global state `S`.
 */
export const mockEsc = (x: unknown) =>
  String(x ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]!);

export const makeMock = (S: { env: 'paper' | 'live'; theme: 'light' | 'dark' }) => {
  const isLive = () => S.env === 'live',
    EC = () => (isLive() ? 'Live' : 'Paper');
  const envPill = (x = '') => '<span class="pill ' + (isLive() ? 'warn' : 'teal') + '">' + EC() + (x ? ' ' + x : '') + '</span>';
  const esc = mockEsc;
  const paths: Record<string, string> = {
    desk: 'M4 13a8 8 0 0 1 16 0 M12 13l4-5 M3 18h18',
    lock: 'M6 11h12v10H6z M8.5 11V8a3.5 3.5 0 0 1 7 0v3',
    warn: 'M12 3l10 18H2z M12 10v5 M12 18h.01',
    info: 'M12 21a9 9 0 1 1 0-18 9 9 0 0 1 0 18z M12 11v5 M12 8h.01',
    room: 'M3 17l4-5 3 3 5-7 6 6 M3 21h18 M7 3v4 M12 3v2 M17 3v4',
  };
  const icon = (k: string) => '<span class="ico" aria-hidden="true"><svg viewBox="0 0 24 24"><path d="' + (paths[k] || paths.desk) + '"/></svg></span>';
  const AG = [
    { c: '#D7DCE5', l: '#475467', g: 'M12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6z M12 3v6 M12 15v6 M3 12h6 M15 12h6' },
    { c: '#7CC4FF', l: '#1570C9', g: 'M4 5h13v14H6a2 2 0 0 1-2-2z M17 9h3v8a2 2 0 0 1-2 2 M8 9h5 M8 13h5' },
    { c: '#5FD4D6', l: '#0E8A8C', g: 'M7 4v4 M7 16v4 M5 8h4v8H5z M17 3v3 M17 13v5 M15 6h4v7h-4z' },
    { c: '#8E9BFF', l: '#4F5BD5', g: 'M17 5H7l6 7-6 7h10' },
    { c: '#F28DC8', l: '#C2318A', g: 'M4 6h16 M4 12h11 M4 18h6 M18 15l2 2-2 2' },
    { c: '#F5B544', l: '#B26A00', g: 'M5 9h14 M5 15h14 M15 5l-6 14' },
    { c: '#FF9C7A', l: '#D4532A', g: 'M12 21a9 9 0 1 1 0-18 9 9 0 0 1 0 18z M12 16a4 4 0 1 1 0-8 4 4 0 0 1 0 8z M12 12h.01' },
    { c: '#5FD6A5', l: '#0F8A5F', g: 'M2 12q10-13 20 0-10 13-20 0z M12 15a3 3 0 1 1 0-6 3 3 0 0 1 0 6z' },
    { c: '#B8D96A', l: '#5E7F12', g: 'M6 3h12v18l-3-2-3 2-3-2-3 2z M9 10l2 2 4-4' },
  ];
  const AG_GATE = { c: '#8FA3B8', l: '#5B6B7F', g: 'M4 12h12 M12 6l6 6-6 6 M20 5v14' },
    AG_YOU = { c: '#B5A6FA', l: '#5B45E0', g: 'M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8z M4 21q0-7 8-7t8 7' };
  const agentMeta = (role: number) => (role === -1 ? AG_GATE : role === -2 ? AG_YOU : AG[role]!);
  const isLight = () => (S.theme || 'light') === 'light';
  const agentColor = (role: number) => {
    const a = agentMeta(role);
    return isLight() ? a.l : a.c;
  };
  const aglyph = (role: number, cls = '') => {
    const a = agentMeta(role);
    return '<span class="ag ' + cls + '" style="--c:' + agentColor(role) + '" aria-hidden="true"><svg viewBox="0 0 24 24"><path d="' + a.g + '"/></svg></span>';
  };
  const markHTML = (st: string[] | null) =>
    '<span class="mark" aria-hidden="true">' +
    AG.map((_a, i) => '<i style="--c:' + agentColor(i) + '" class="' + (!st ? 'on' : st[i] === 'think' || st[i] === 'tool' ? 'act' : st[i] === 'queued' ? '' : st[i] === 'done' ? 'idle' : 'on') + '"></i>').join('') +
    '</span>';
  const spark = (vals: number[], color: string) => {
    const mn = Math.min(...vals),
      mx = Math.max(...vals),
      d = vals.map((v, i) => (i ? 'L' : 'M') + ((i * 84) / (vals.length - 1)).toFixed(1) + ' ' + (27 - ((v - mn) / (mx - mn || 1)) * 24).toFixed(1)).join(' ');
    return '<svg class="spark" viewBox="0 0 84 30" aria-hidden="true"><path d="' + d + '" fill="none" style="stroke:' + color + '" stroke-width="1.6" stroke-linecap="round"/></svg>';
  };
  const TS = { n: ['rgba(var(--ink),.07)', 'var(--sub)'], b: ['var(--blue-bg)', 'var(--blue-t)'], a: ['var(--amber-bg)', 'var(--amber-t)'], g: ['var(--green-bg)', 'var(--green-t)'], r: ['var(--red-bg)', 'var(--red-t)'], v: ['var(--violet-bg)', 'var(--violet-t)'] };
  const tagStyle: Record<string, string[]> = { Observe: TS.n, Decision: TS.b, Plan: TS.b, Dissent: TS.a, Order: TS.n, Buy: TS.g, Sell: TS.r, Asked: TS.v, Answered: TS.v, Review: TS.g, Gate: TS.n };
  const tagHTML = (k: string) => {
    const t = tagStyle[k] || tagStyle.Observe!;
    return '<span class="tg" style="background:' + t[0] + ';color:' + t[1] + '">' + esc(k) + '</span>';
  };
  const pill = (s: string, cl = '') => '<span class="pill ' + cl + '">' + esc(s) + '</span>';
  const btn = (label: string, action: string, style = '', arg = '', extra = '') => '<button type="button" class="btn ' + style + '" data-do="' + action + '" data-arg="' + esc(arg) + '" ' + extra + '>' + label + '</button>';
  const link = (label: string, route: string, style = '') => '<a class="btn ' + style + '" href="#' + route + '">' + label + '</a>';
  const field = (label: string, control: string, help = '') => '<label class="field"><span>' + label + '</span>' + control + (help ? '<small>' + help + '</small>' : '') + '</label>';
  const input = (name: string, value: string, type = 'text', attrs = '') => '<input name="' + name + '" type="' + type + '" value="' + esc(value) + '" ' + attrs + '>';
  const select = (name: string, options: (string | string[])[], value: string, attrs = '') =>
    '<select name="' + name + '" ' + attrs + '>' + options.map((o) => { const [v, l] = Array.isArray(o) ? o : [o, o]; return '<option value="' + esc(v) + '" ' + (String(v) === String(value) ? 'selected' : '') + '>' + esc(l) + '</option>'; }).join('') + '</select>';
  const card = (title: string, body: string, action = '', sub = '') => '<section class="card"><div class="cardhead"><div><h2>' + title + '</h2>' + (sub ? '<small>' + sub + '</small>' : '') + '</div>' + action + '</div>' + body + '</section>';
  const head = (title: string, sub: string, actions = '') => '<div class="pagehead"><div><h1>' + title + '</h1><p>' + sub + '</p></div><div class="actions">' + actions + '</div></div>';
  const row = (l: string, r: string) => '<div class="row"><div>' + l + '</div><div>' + r + '</div></div>';
  const table = (headers: string[], rows: string[][], numCols: number[] = []) =>
    '<div class="tbl"><table><thead><tr>' + headers.map((h, i) => '<th scope="col" class="' + (numCols.includes(i) ? 'num' : '') + '">' + h + '</th>').join('') + '</tr></thead><tbody>' +
    rows.map((a) => '<tr>' + a.map((x, i) => '<td data-label="' + esc(String(headers[i] || 'Action').replace(/<[^>]+>/g, '')) + '" class="' + (numCols.includes(i) ? 'num' : '') + '">' + x + '</td>').join('') + '</tr>').join('') + '</tbody></table></div>';
  const badge = (t: string, i = 0) => '<span class="sigil t' + (i % 4) + '" aria-hidden="true">' + esc(t) + '</span>';
  const pair = (name: string, sub: string) => '<div><strong>' + esc(name) + '</strong><small>' + esc(sub) + '</small></div>';
  const kpi = (l: string, v: string, f: string, cls = '') => '<div class="kpi"><div class="k">' + l + '</div><div class="v ' + cls + '">' + v + '</div><div class="f">' + f + '</div></div>';
  const notice = (t: string, cls = '') => '<div class="notice ' + cls + '">' + icon(cls ? 'warn' : 'info') + '<div>' + t + '</div></div>';
  const empty = (t: string) => '<div class="empty">' + t + '</div>';
  return { envPill, icon, aglyph, markHTML, spark, tagHTML, pill, btn, link, field, input, select, card, head, row, table, badge, pair, kpi, notice, empty, agentColor };
};

/** Parse and re-serialise so attribute order and `selected=""` style differences vanish. */
export function norm(html: string): string {
  const t = document.createElement('template');
  t.innerHTML = html;
  const walk = (n: Element) => {
    const attrs = [...n.attributes].map((a) => [a.name, a.value] as const).sort(([a], [b]) => a.localeCompare(b));
    for (const [k] of attrs) n.removeAttribute(k);
    for (const [k, v] of attrs) n.setAttribute(k, v);
    [...n.children].forEach(walk);
  };
  [...t.content.children].forEach(walk);
  return t.innerHTML;
}
