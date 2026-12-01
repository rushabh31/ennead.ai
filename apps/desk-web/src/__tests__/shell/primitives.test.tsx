// @vitest-environment jsdom
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, beforeEach, describe, expect, test } from 'vitest';
import { resetBook, setEnv } from '../../theme/book';
import { setTheme } from '../../theme/theme';
import {
  AG,
  AGlyph,
  Badge,
  Btn,
  Card,
  Empty,
  EnvPill,
  Field,
  Head,
  Icon,
  Input,
  Kpi,
  LinkTo,
  Mark,
  Notice,
  Pair,
  Pill,
  Row,
  Select,
  Spark,
  Table,
  Tag,
  agentColor,
  paths,
} from '../../ui/primitives';
import { makeMock, norm } from './mock';

const S = { env: 'paper' as 'paper' | 'live', theme: 'light' as 'light' | 'dark' };
const m = makeMock(S);
const eq = (node: React.ReactElement, expected: string) => expect(norm(renderToStaticMarkup(node))).toBe(norm(expected));

beforeEach(() => {
  S.env = 'paper';
  S.theme = 'light';
  resetBook();
  setTheme('light');
});
afterEach(() => {
  resetBook();
  setTheme('light');
});

describe('primitives emit the mock markup', () => {
  test('icon: known, unknown and every mock key present', () => {
    eq(<Icon k="desk" />, m.icon('desk'));
    eq(<Icon k="lock" />, m.icon('lock'));
    eq(<Icon k="nope" />, m.icon('nope'));
    expect(Object.keys(paths)).toHaveLength(32);
    for (const k of ['golive', 'guard', 'models', 'live', 'spark', 'menu']) expect(paths[k]).toBeTruthy();
  });

  test('pill, btn, link, field, input, select', () => {
    eq(<Pill cl="mint">Active</Pill>, m.pill('Active', 'mint'));
    eq(<Pill>{'x & <y>'}</Pill>, m.pill('x & <y>'));
    eq(<Btn label="Approve" action="approve" style_="primary lg" arg="R-1" />, m.btn('Approve', 'approve', 'primary lg', 'R-1'));
    eq(<Btn label="Go" action="go" />, m.btn('Go', 'go'));
    eq(<LinkTo label="Open" route="room" style_="lg" />, m.link('Open', 'room', 'lg'));
    eq(<Field label="Name" help="Help text"><span>c</span></Field>, m.field('Name', '<span>c</span>', 'Help text'));
    eq(<Field label="Name"><span>c</span></Field>, m.field('Name', '<span>c</span>'));
    eq(<Input name="cap" value={5} type="number" />, m.input('cap', '5', 'number'));
    eq(
      <Select name="tz" options={['UTC', ['EST', 'Eastern']]} value="EST" />,
      m.select('tz', ['UTC', ['EST', 'Eastern']], 'EST'),
    );
  });

  test('card, head, row', () => {
    eq(<Card title="Title" action={<a href="#x">x</a>} sub="Sub">body</Card>, m.card('Title', 'body', '<a href="#x">x</a>', 'Sub'));
    eq(<Card title="Title">body</Card>, m.card('Title', 'body'));
    eq(<Head title={<>Live <em>access</em></>} sub="Sub" />, m.head('Live <em>access</em>', 'Sub'));
    eq(<Head title="T" sub="S" actions={<EnvPill x="book" />} />, m.head('T', 'S', m.envPill('book')));
    eq(<Row l="a" r="b" />, m.row('a', 'b'));
  });

  test('table: data-label cells, empty header is Action, num columns', () => {
    const headers = ['Symbol', 'Qty', ''];
    const rows = [['KITE', '16', 'x'], ['ORLN', '4', 'y']];
    eq(<Table headers={headers} rows={rows} numCols={[1]} />, m.table(headers, rows, [1]));
    eq(<Table headers={headers} rows={rows} />, m.table(headers, rows));
  });

  test('badge, pair, kpi, notice, empty', () => {
    eq(<Badge t="KI" i={5} />, m.badge('KI', 5));
    eq(<Pair name="Kite & Co" sub="Event" />, m.pair('Kite & Co', 'Event'));
    eq(<Kpi l="Equity" v="$1.00" f="foot" cls="pos" />, m.kpi('Equity', '$1.00', 'foot', 'pos'));
    eq(<Kpi l="Equity" v="$1.00" f="foot" />, m.kpi('Equity', '$1.00', 'foot'));
    eq(<Notice>Heads up</Notice>, m.notice('Heads up'));
    eq(<Notice cls="warn">Careful</Notice>, m.notice('Careful', 'warn'));
    eq(<Empty>Nothing</Empty>, m.empty('Nothing'));
  });

  test('envPill follows the book', () => {
    eq(<EnvPill />, m.envPill());
    setEnv('live');
    S.env = 'live';
    eq(<EnvPill x="session" />, m.envPill('session'));
  });
});

describe('agents, tags, spark', () => {
  test('aglyph for every role incl. gate and you, with size classes', () => {
    for (const role of [-2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 8]) {
      eq(<AGlyph role={role} />, m.aglyph(role));
      eq(<AGlyph role={role} cls="xs" />, m.aglyph(role, 'xs'));
    }
    eq(<AGlyph role={3} cls="lg act" />, m.aglyph(3, 'lg act'));
  });

  test('agent colour is theme-aware', () => {
    expect(agentColor(1, 'light')).toBe('#1570C9');
    expect(agentColor(1, 'dark')).toBe('#7CC4FF');
    setTheme('dark');
    S.theme = 'dark';
    expect(agentColor(1)).toBe('#7CC4FF');
    eq(<AGlyph role={1} />, m.aglyph(1));
    expect(AG).toHaveLength(9);
  });

  test('crew mark: brand (all on) and per-state', () => {
    eq(<Mark />, m.markHTML(null));
    const st = ['done', 'think', 'tool', 'queued', 'idle', 'wait', 'answer', 'queued', 'done'];
    eq(<Mark states={st as never} />, m.markHTML(st));
  });

  test('tag: known, unknown falls back to Observe, escapes', () => {
    for (const k of ['Observe', 'Decision', 'Dissent', 'Buy', 'Sell', 'Asked', 'Gate', 'Whatever', 'A<B']) eq(<Tag kind={k} />, m.tagHTML(k));
  });

  test('spark path geometry', () => {
    eq(<Spark vals={[1, 3, 2, 5, 4]} color="var(--accent)" />, m.spark([1, 3, 2, 5, 4], 'var(--accent)'));
    eq(<Spark vals={['1.5', '1.5', '1.5']} color="red" />, m.spark([1.5, 1.5, 1.5], 'red'));
  });
});
