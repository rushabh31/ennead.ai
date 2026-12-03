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

const skipText = (code: string): string => copy.deskStatus.skip[code] ?? copy.deskStatus.skipOther(code);

/**
 * `liveSymbols` (the live book of a real workspace, Opportunities only): the live connection's universe, so each row says
 * whether it is in it. The app never adds a symbol itself.
 */
export function OppRows({ list, compact = false, liveSymbols }: { list: readonly CandidateX[]; compact?: boolean; liveSymbols?: readonly string[] }) {
  return (
    <div className="opps">
      {list.map((c, i) => {
        const { s, w, left } = bar(c.score);
        return (
          <div className={'opp' + (compact ? ' c' : '')} key={c.sym}>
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
              {/* real desk row 9: a discovery item carries `reason_code`; a run's skipped row does not and stays as it is */}
              {c.state === 'Skipped' && c.reason_code ? skipText(c.reason_code) : (c.valid_until ?? '')}
              {liveSymbols ? ' · ' + (liveSymbols.includes(c.sym) ? copy.deskStatus.inLiveSymbols : copy.deskStatus.notInLiveSymbols) : null}
            </div>
            <Pill cl={c.state === 'Eligible' ? 'mint' : ''}>{c.state}</Pill>
            <div className="o-act">
              <Btn label="Inspect" action="candidate" style_="sm" arg={c.sym} onClick={() => openCandidate(c)} />
            </div>
          </div>
        );
      })}
    </div>
  );
}
