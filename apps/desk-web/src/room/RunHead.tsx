/** The run head (mock lines 915-917): instrument, price, change, status, the four stats and Flatten. */
import { money, smoney } from '../ui/format';
import { Badge, Btn, Pill } from '../ui/primitives';
import { atBar, isNeg, strategyLabel, unsigned, type RoomData } from './data';

interface Props {
  d: RoomData;
  sh: number;
  known: number;
  held: number;
  /** a past bar is shown, or the replay is on */
  replay: boolean;
  playing: boolean;
  canFlatten: boolean;
  onFlatten: () => void;
}

/** Finding edge 7 (X-1): an exploration run trades without model support; never presented as edge or profit. */
export const EXPLORATION_LABEL = 'Exploration: no edge shown';

export function RunHead({ d, sh, known, held, replay, playing, canFlatten, onFlatten }: Props) {
  const last = Math.min(sh, d.bars.length - 1);
  const close = d.bars[last]!.close;
  const quote = atBar(d.quoteByBar, last, d.quote, d.clock.bar);
  const pnl = atBar(d.pnlByBar, last, d.marketPnl, d.clock.bar);
  const spend = atBar(d.spendByBar, known, d.snap.spend.settled, d.clock.bar) ?? d.snap.spend.settled;
  const strategy = strategyLabel(d.proposal?.strategy_version);
  const cap =
    d.expectedCost && Number(d.expectedCost) > 0 ? Math.min(100, (Number(spend) / Number(d.expectedCost)) * 100) : 0;
  const fin = d.ended;
  const status = replay ? (
    <Pill cl="info">{'Replay · ' + d.label(last)}</Pill>
  ) : fin ? (
    <Pill cl={d.status === 'Closed' ? '' : 'warn'}>{d.status}</Pill>
  ) : d.pending ? (
    <Pill cl="vio">Waiting for you</Pill>
  ) : (
    <span className="pill mint">
      <span className={'dot ' + (playing ? 'live' : '')} />
      {playing ? 'Live' : 'Paused'}
    </span>
  );
  const mandate = d.snap.run.mandate_name ?? '';
  return (
    <section className="card runhead" aria-label="Run summary">
      <div className="inst">
        <Badge t={d.symbol.slice(0, 2)} i={0} />
        <div>
          <div
            style={{
              display: 'flex',
              alignItems: 'baseline',
              gap: 12,
              flexWrap: 'wrap',
            }}
          >
            <span className="tick">{d.symbol}</span>
            <span className="px">{close}</span>
            {quote ? (
              <span className={'chg ' + (isNeg(quote.change) ? 'neg' : 'pos')}>
                {(isNeg(quote.change) ? '▼ −' : '▲ +') + unsigned(quote.change) + ' (' + quote.pct + '%)'}
              </span>
            ) : null}
            {status}
            {d.snap.run.lane === 'exploration' ? <Pill cl="warn">{EXPLORATION_LABEL}</Pill> : null}
          </div>
          <small>
            {[
              d.displayId,
              strategy,
              mandate,
              d.auto ? 'automatic execution' : 'you review each order',
              d.live ? 'live broker account' : 'paper simulator',
            ]
              .filter(Boolean)
              .join(' · ')}
          </small>
        </div>
      </div>
      <div className="grow" />
      <div className="stat">
        <span className="eyebrow">Waiting for</span>
        <b className="txt">{d.waitingFor}</b>
      </div>
      <div className="stat">
        <span className="eyebrow">Position</span>
        <b>{held ? held + ' sh' : 'Flat'}</b>
      </div>
      <div className="stat">
        <span className="eyebrow">Market P&amp;L</span>
        <b className={pnl === null ? '' : isNeg(pnl) ? 'neg' : 'pos'}>{pnl === null ? '—' : smoney(pnl)}</b>
      </div>
      <div className="stat" style={{ minWidth: 104 }}>
        <span className="eyebrow">Model spend</span>
        <b>{money(spend)}</b>
        <div className="hbar" style={{ marginTop: 2, height: 4 }}>
          <i style={{ width: cap + '%', background: 'var(--accent)' }} />
        </div>
      </div>
      <Btn
        label="Flatten position"
        action="flatten"
        style_="danger"
        arg={d.displayId}
        disabled={!canFlatten}
        onClick={onFlatten}
      />
    </section>
  );
}
