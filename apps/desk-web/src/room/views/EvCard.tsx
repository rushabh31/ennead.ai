/**
 * One evidence card (reference `evCard`) and the "Evidence behind this line" block of a transcript row (`evForEvent`).
 * Every string is server data rendered as plain React text; the only UI-composed provenance text is the suffix map.
 */
import { Fragment } from 'react';
import { AGlyph } from '../../ui/primitives';
import { useTheme } from '../../theme';
import type { Ev, RoomData } from '../data';
import { evTagStyle, sourceLine, type RunSource } from './copy';
import type { EvidenceCard } from './types';
import { cardsFor } from './viewData';

/** The run's source as the cards' read reported it (`RunEvidence.run_source`), else the room's own. */
export const runSourceOf = (d: Pick<RoomData, 'market'>, runSource?: RunSource | null): RunSource =>
  runSource ?? (d.market ? 'market' : 'fixture');

export function EvCard({
  d,
  x,
  jump,
  runSource,
}: {
  d: RoomData;
  x: EvidenceCard;
  jump?: (bar: number) => void;
  runSource?: RunSource | null;
}) {
  useTheme();
  const t = evTagStyle(x.type);
  return (
    <article className="ev">
      <div className="actions" style={{ justifyContent: 'space-between', alignItems: 'flex-start' }}>
        <span className="actions" style={{ gap: '6px' }}>
          <AGlyph role={x.role} cls="xs" />
          <span className="tg" style={{ background: t[0], color: t[1] }}>
            {x.type}
          </span>
          <span className="dim" style={{ fontSize: '11.5px' }}>
            {'E-' + x.number}
          </span>
        </span>
        {jump ? (
          <button type="button" className="btn sm ghost" data-do="evJump" data-arg={String(x.bar)} onClick={() => jump(x.bar)}>
            {d.label(x.bar) + ' on chart'}
          </button>
        ) : null}
      </div>
      <h4>{x.title}</h4>
      {x.body ? <p>{x.body}</p> : null}
      <dl>
        {(x.facts ?? []).map(([k, v], i) => (
          <Fragment key={i}>
            <dt>{k}</dt>
            <dd>{v}</dd>
          </Fragment>
        ))}
      </dl>
      <div className="evsrc">{sourceLine(x, runSourceOf(d, runSource))}</div>
    </article>
  );
}

/** The cards behind one transcript row; nothing when the row cites none. C's Transcript passes the run's cards. */
export function EvidenceBehind({
  d,
  e,
  cards,
  runSource,
}: {
  d: RoomData;
  e: Ev;
  cards: readonly EvidenceCard[];
  runSource?: RunSource | null;
}) {
  const xs = cardsFor(cards, e);
  if (!xs.length) return null;
  return (
    <>
      <div className="eyebrow" style={{ margin: '10px 0 8px' }}>
        {'Evidence behind this line · ' + xs.length}
      </div>
      <div className="evgrid" style={{ marginBottom: '10px' }}>
        {xs.map((x) => (
          <EvCard key={x.ref + '|' + x.number} d={d} x={x} runSource={runSource} />
        ))}
      </div>
    </>
  );
}
