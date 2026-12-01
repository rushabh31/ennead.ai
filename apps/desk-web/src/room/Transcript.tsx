/** The transcript (mock `feedMarkup`) and the caption line (mock `capHTML`). */
import { useMemo, type CSSProperties, type ReactNode } from 'react';
import { clockAt, money } from '../ui/format';
import { AGlyph, agentColor, Empty, Tag } from '../ui/primitives';
import { useTheme } from '../theme';
import { actorOf, type Ev, type RoomData } from './data';
import { useRunEvidence, views, type EvidenceCard } from './viewSlots';

const colour = (role: number) => ({ '--c': agentColor(role) }) as CSSProperties;

export function Caption({ e, live, label = clockAt }: { e: Ev | undefined; live: boolean; label?: (bar: number) => string }): ReactNode {
  if (!e)
    return (
      <>
        <span className="ag lg" style={{ '--c': 'var(--dim)' } as CSSProperties} />
        <div>
          <p className="muted">The crew has not spoken yet.</p>
        </div>
      </>
    );
  return (
    <>
      <AGlyph role={e.role} cls="lg" />
      <div>
        <span className="who" style={{ color: agentColor(e.role) }}>
          {actorOf(e.role, live)}
        </span>
        <time>{label(e.bar)} ET</time>
        <Tag kind={e.kind} />
        <p>
          <b>{e.title}.</b> {e.detail}
        </p>
      </div>
    </>
  );
}

const tokens = (n: number | null) => (n === null || n === undefined ? null : n.toLocaleString('en-US'));

function Detail({ d, e, cards }: { d: RoomData; e: Ev; cards: readonly EvidenceCard[] }) {
  const rs = e.role >= 0 ? d.roleStates.find((r) => r.index === e.role) : undefined;
  const tin = tokens(rs?.input_tokens ?? null);
  const tout = tokens(rs?.output_tokens ?? null);
  return (
    <div className="fdetail">
      <div className="kv">
        {rs ? (
          <>
            <div>
              <small>Model</small>
              <b>{rs.model}</b>
            </div>
            <div>
              <small>Profile revision</small>
              <b>v{rs.profile_revision}</b>
            </div>
            <div>
              <small>Tokens in / out</small>
              <b>{tin === null ? 'Pending' : tin + ' / ' + tout}</b>
            </div>
            <div>
              <small>Attributed cost</small>
              <b>{rs.cost === null ? 'Pending' : money(rs.cost)}</b>
            </div>
          </>
        ) : (
          <div>
            <small>Source</small>
            <b>
              {e.role === -1 ? (d.live ? 'Broker gateway' : 'Local broker simulator') : 'Your action in this workspace'}
            </b>
          </div>
        )}
        <div>
          <small>Event ID</small>
          <b>{d.displayId + '-' + e.seq}</b>
        </div>
      </div>
      <views.EvidenceBehind d={d} e={e} cards={cards} />
      <details>
        <summary>Developer event</summary>
        <pre>{JSON.stringify(e.envelope, null, 2)}</pre>
      </details>
    </div>
  );
}

interface Props {
  d: RoomData;
  sh: number;
  filter: number | null;
  open: number | null;
  hot: number | null;
  onOpen: (id: number) => void;
}

const NONE: readonly EvidenceCard[] = [];

export function Transcript({ d, sh, filter, open, hot, onOpen }: Props) {
  useTheme();
  // the evidence behind a line is read only while a row is open (a closed transcript costs no request)
  const { cards } = useRunEvidence(d.runId, undefined, {
    enabled: open !== null,
    seq: d.snap.last_seq,
    environment: d.live ? 'live' : 'paper',
  });
  const bySeq = useMemo(() => {
    const m = new Map<number, EvidenceCard[]>();
    for (const c of cards) for (const seq of c.event_seqs) m.set(seq, [...(m.get(seq) ?? []), c]);
    return m;
  }, [cards]);
  let list = d.events.filter((e) => e.bar <= sh);
  if (filter !== null) list = list.filter((e) => e.bar === filter);
  if (!list.length)
    return (
      <Empty>
        {filter !== null
          ? `No agent spoke on the ${d.label(filter)} candle. The market moved on its own.`
          : 'No commentary yet.'}
      </Empty>
    );
  return (
    <>
      {list
        .slice()
        .reverse()
        .map((e) => (
          <FeedRow
            key={e.id}
            d={d}
            e={e}
            open={open === e.id}
            hot={hot === e.bar}
            onOpen={onOpen}
            cards={open === e.id ? (bySeq.get(e.seq) ?? NONE) : NONE}
          />
        ))}
    </>
  );
}

function FeedRow({
  d,
  e,
  open,
  hot,
  onOpen,
  cards,
}: {
  d: RoomData;
  e: Ev;
  open: boolean;
  hot: boolean;
  onOpen: (id: number) => void;
  cards: readonly EvidenceCard[];
}) {
  return (
    <>
      <button
        type="button"
        className={'fi' + (hot ? ' hot' : '')}
        style={colour(e.role)}
        data-do="feedOpen"
        data-arg={String(e.id)}
        data-hbar={String(e.bar)}
        data-hov={e.ov ?? ''}
        data-eid={String(e.id)}
        data-fbar={String(e.bar)}
        aria-expanded={open}
        onClick={(ev) => {
          onOpen(e.id);
          // like the mock: the row keeps focus (Safari does not focus a clicked button)
          ev.currentTarget.focus({ preventScroll: true });
        }}
      >
        <AGlyph role={e.role} />
        <time>{d.label(e.bar)}</time>
        <span>
          <span className="who" style={{ color: agentColor(e.role) }}>
            {actorOf(e.role, d.live)}
          </span>
          <span className="dim"> · </span>
          <span className="what">
            <b>{e.title}.</b> {e.detail}
          </span>
        </span>
        <Tag kind={e.kind} />
      </button>
      {open ? <Detail d={d} e={e} cards={cards} /> : null}
    </>
  );
}
