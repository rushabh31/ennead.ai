/** Mock `candidate(sym)`: the dialog body. Reads the store, so the watchlist button follows preferences. */
import { toast } from '../../shell/toast';
import { useActions } from '../../state/actions';
import { useStore } from '../../state/store';
import { moneyStr } from '../../ui/format';
import { Btn, EnvPill, Pair, Pill, Row } from '../../ui/primitives';
import { bp, openRun, pairName, useRunSymbol } from './data';

export function CandidateDialog({ sym }: { sym: string }) {
  const { candidates, prefs } = useStore();
  const { toggleWatch } = useActions();
  const c = candidates?.items.find((v) => v.sym === sym);
  const runSymbol = useRunSymbol(candidates?.run_id);
  if (!c) return null;
  const watched = prefs?.watchlist?.includes(sym) ?? false;
  const alts = c.pairs.filter((p) => p.strategy_version !== c.strategy_version);
  const toggle = async () => {
    try {
      await toggleWatch(sym);
    } catch (error) {
      toast((error as Error).message);
    }
  };
  return (
    <>
      <div className="actions">
        <Pill cl={c.state === 'Eligible' ? 'mint' : ''}>{c.state}</Pill>
        <EnvPill x="research" />
      </div>
      <h3 style={{ margin: '16px 0 4px', fontSize: 17 }}>{c.strategy + ' v' + c.v}</h3>
      <p className="muted" style={{ margin: '0 0 10px' }}>
        {c.why}
      </p>
      <Row l="Conservative net payoff" r={c.edge == null ? 'Unavailable' : moneyStr(c.edge)} />
      <Row l="Estimated tail loss" r={c.tail == null ? 'Unavailable' : moneyStr(c.tail)} />
      <Row l="Risk-adjusted score" r={c.score == null ? 'Excluded' : bp(c.score) + ' bp'} />
      <Row l="Validity" r={c.valid_until ?? 'Unavailable'} />
      {alts.length ? (
        <>
          <h3 style={{ fontSize: 13, margin: '16px 0 4px' }} className="eyebrow">
            Other strategies on this instrument
          </h3>
          {alts.map((p) => (
            <Row
              key={p.strategy_version}
              l={<Pair name={pairName(p)} sub={p.note ?? ''} />}
              r={<span className="mono">{p.score == null ? '—' : bp(p.score) + ' bp'}</span>}
            />
          ))}
        </>
      ) : null}
      <div className="formactions">
        <Btn label={watched ? 'Remove from watchlist' : 'Add to watchlist'} action="watch" arg={sym} onClick={toggle} />
        {candidates?.run_id && runSymbol === sym ? (
          <Btn label="Open live trade view" action="openRun" style_="primary" arg={candidates.display_id ?? ''} onClick={() => openRun(candidates.run_id!)} />
        ) : null}
      </div>
    </>
  );
}
