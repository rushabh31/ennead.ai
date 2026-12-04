/** Mock `oppRows(list, compact)`: ranked candidate rows with the score bar. */
import type { CandidateX } from '../../api/types';
import { copy } from '../../copy';
import { openDialog } from '../../shell/dialog';
import { moneyStr } from '../../ui/format';
import { Badge, Btn, Pair, Pill } from '../../ui/primitives';
import { CandidateDialog } from './CandidateDialog';
import { bp } from './data';

export const openCandidate = (c: CandidateX): void => openDialog(c.sym + ' · ' + c.name, <CandidateDialog sym={c.sym} />);

/** Score bar geometry: the only place a score is a number (pixels). */
function bar(score: string | null) {
  const s = score == null ? null : Number(score);
  // Zero sits at 20%: a positive bar may use the 80% to its right, a negative one only the 20% to its left.
  const w = s == null ? 0 : Math.min((Math.abs(s) / 25) * 100, s >= 0 ? 80 : 20);
  const left = s == null ? 20 : s >= 0 ? 20 : 20 - w;
  return { s, w, left };
}

export const skipText = (code: string): string => copy.deskStatus.skip[code] ?? copy.deskStatus.skipOther(code);

/**
 * A candidate the desk passed on outside the ranking (Rust design UI1): a selection-funnel row that did not qualify or
 * a missed opportunity. It has no name, strategy, score or money, so it renders like the mock's excluded MRDN row.
 */
export interface Passed {
  sym: string;
  code: string;
}

type Cells = Pick<CandidateX, 'sym' | 'name' | 'strategy' | 'v' | 'score' | 'edge' | 'tail' | 'state'> & { valid: string; inspect?: () => void };

function OppRow({ c, i, compact }: { c: Cells; i: number; compact: boolean }) {
  const { s, w, left } = bar(c.score);
  return (
    <div className={'opp' + (compact ? ' c' : '')}>
      <span className="rank" aria-hidden="true">
        {i + 1}
      </span>
      <div className="listrow o-inst">
        <Badge t={c.sym.slice(0, 2)} i={i} />
        <Pair name={c.sym} sub={c.name} />
      </div>
      <div className="o-strat">
        <span className="lab">Best strategy</span>
        {c.strategy ? c.strategy + ' v' + c.v : '—'}
      </div>
      <div className="o-score">
        <span className="lab">
          {'Score · '}
          {c.score == null ? (
            'excluded'
          ) : (
            <b className="mono" style={{ color: 'var(--text)' }}>
              {(s! > 0 ? '+' : '') + bp(c.score) + ' bp'}
            </b>
          )}
        </span>
        <div className="scorebar" style={{ marginTop: 7 }}>
          <i style={{ left: left + '%', width: w + '%', background: s! > 0 ? 'var(--green)' : 'var(--red)' }} />
        </div>
      </div>
      <div className="o-n1">
        <span className="lab">Net edge</span>
        <span className="numv">{c.edge == null ? '—' : moneyStr(c.edge)}</span>
      </div>
      <div className="o-n2">
        <span className="lab">Tail loss</span>
        <span className="numv">{c.tail == null ? '—' : moneyStr(c.tail)}</span>
      </div>
      <div className="o-valid dim" style={{ fontSize: 12.5 }}>
        {c.valid}
      </div>
      <Pill cl={c.state === 'Eligible' ? 'mint' : ''}>{c.state}</Pill>
      {/* a passed-on row has no candidate dialog to open (no mock for one yet: D3), so its action cell stays empty */}
      <div className="o-act">{c.inspect ? <Btn label="Inspect" action="candidate" style_="sm" arg={c.sym} onClick={c.inspect} /> : null}</div>
    </div>
  );
}

/**
 * `liveSymbols` (the live book of a real workspace, Opportunities only): the live connection's universe, so each row says
 * whether it is in it. The app never adds a symbol itself. `passed` rows follow the ranked candidates.
 */
export function OppRows({
  list,
  compact = false,
  liveSymbols,
  passed = [],
}: {
  list: readonly CandidateX[];
  compact?: boolean;
  liveSymbols?: readonly string[];
  passed?: readonly Passed[];
}) {
  const live = (sym: string) => (liveSymbols ? ' · ' + (liveSymbols.includes(sym) ? copy.deskStatus.inLiveSymbols : copy.deskStatus.notInLiveSymbols) : '');
  return (
    <div className="opps">
      {list.map((c, i) => (
        <OppRow
          key={c.sym}
          i={i}
          compact={compact}
          // real desk row 9: a discovery item carries `reason_code`; a run's skipped row does not and stays as it is
          c={{ ...c, valid: (c.state === 'Skipped' && c.reason_code ? skipText(c.reason_code) : (c.valid_until ?? '')) + live(c.sym), inspect: () => openCandidate(c) }}
        />
      ))}
      {passed.map((p, j) => (
        <OppRow
          key={p.sym}
          i={list.length + j}
          compact={compact}
          c={{ sym: p.sym, name: '', strategy: '', v: 0, score: null, edge: null, tail: null, state: 'Skipped', valid: skipText(p.code) + live(p.sym) }}
        />
      ))}
    </div>
  );
}
