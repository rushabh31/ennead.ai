/**
 * Agent Room · Story view (reference `storyMarkup`, `storyStat`, `storySet`): the run's lines as chapters, with a
 * pinned static chart redrawn to the bar of the active line. Every number and title is server data.
 */
import { memo, useCallback, useMemo, useRef, useState, type ReactNode } from 'react';
import { AGlyph, agentColor, Tag } from '../../ui/primitives';
import { smoney } from '../../ui/format';
import { useTheme } from '../../theme';
import { Chart } from '../Chart';
import { actorOf, isNeg, type Ev, type RoomData } from '../data';
import { STORY_BLURB } from './copy';
import type { EvidenceCard } from './types';
import { useStorySync } from './useStorySync';
import { cardsBySeq, phaseAt, useRunEvidence } from './viewData';

export interface StoryViewProps {
  d: RoomData;
  /** the run clock (d.rank); the Story ignores replay, as the reference does */
  known: number;
  /** C renders the call card here while a decision waits */
  callCard: ReactNode | null;
}

function StoryStat({ d, bar }: { d: RoomData; bar: number }) {
  const b = Math.max(0, Math.min(bar, d.bars.length - 1));
  const shares = d.positionByBar[b]?.shares ?? 0;
  const p = d.pnlByBar[b] ?? null;
  return (
    <>
      <span>
        <b>{d.label(b) + ' ET'}</b>
      </span>
      <span>
        {d.symbol + ' '}
        <b>{d.bars[b]?.close ?? '—'}</b>
      </span>
      <span>
        {'Position '}
        <b>{shares ? shares + ' shares' : 'flat'}</b>
      </span>
      <span>
        {'P&L '}
        <b className={p == null ? '' : isNeg(p) ? 'neg' : 'pos'}>{p == null ? '—' : smoney(p)}</b>
      </span>
    </>
  );
}

const Pin = memo(function Pin({ d, bar, ov }: { d: RoomData; bar: number; ov: string }) {
  return (
    <section className="card" aria-label="Chart following the story">
      <div className="storystat" id="storyStat">
        <StoryStat d={d} bar={bar} />
      </div>
      <div className="tv" id="tv" data-hl={ov}>
        <Chart d={d} sh={bar} filter={null} hover={null} staticMode />
      </div>
      <div className="pad dim" style={{ fontSize: '12px', paddingTop: '8px' }}>
        Scroll the story. The chart redraws to the moment each line was said and highlights what it refers to.
      </div>
    </section>
  );
});

const StoryStep = memo(function StoryStep({
  d,
  e,
  on,
  cards,
  onPick,
  onFocusStep,
}: {
  d: RoomData;
  e: Ev;
  on: boolean;
  cards: readonly EvidenceCard[] | undefined;
  onPick: (e: Ev, el: HTMLElement) => void;
  onFocusStep: (e: Ev) => void;
}) {
  const { theme } = useTheme();
  const shares = d.positionByBar[e.bar]?.shares ?? 0;
  const pnl = d.pnlByBar[e.bar] ?? null;
  return (
    <button
      type="button"
      className={'sstep ' + (on ? 'on' : '')}
      data-do="storyStep"
      data-sid={String(e.id)}
      data-sbar={String(e.bar)}
      data-sov={e.ov || ''}
      onClick={(ev) => onPick(e, ev.currentTarget)}
      onFocus={() => onFocusStep(e)}
    >
      <AGlyph role={e.role} cls="lg" />
      <span>
        <span style={{ fontSize: '12.5px' }}>
          <b style={{ color: agentColor(e.role, theme) }}>{actorOf(e.role, d.live)}</b>{' '}
          <span className="dim">{'· ' + d.label(e.bar) + ' ET'}</span> <Tag kind={e.kind} />
        </span>
        <h4>{e.title}</h4>
        <p>{e.detail}</p>
        {cards?.length ? (
          <span className="fact" style={{ display: 'block' }}>
            {'Rests on: ' + cards.map((x) => x.title).join(' · ')}
          </span>
        ) : null}
        {e.qty ? (
          <span className="fact" style={{ display: 'block' }}>
            {'After this fill: ' + (shares ? shares + ' shares held' : 'flat') + ' · P&L ' + (pnl == null ? '—' : smoney(pnl))}
          </span>
        ) : null}
      </span>
    </button>
  );
});

export function StoryView({ d, known, callCard }: StoryViewProps) {
  const evs = useMemo(() => d.events.filter((e) => e.bar <= known), [d.events, known]);
  const seq = d.snap.last_seq ?? null;
  const { cards } = useRunEvidence(d.runId, undefined, { seq, environment: d.live ? 'live' : 'paper' });
  const bySeq = useMemo(() => cardsBySeq(cards), [cards]);
  const [activeId, setActive] = useState<number | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const pinRef = useRef<HTMLDivElement>(null);
  const stepsKey = evs.map((e) => e.id).join(',');
  const { select } = useStorySync(listRef, pinRef, setActive, stepsKey);
  const onPick = useCallback(
    (e: Ev, el: HTMLElement) => {
      setActive(e.id);
      select(el);
    },
    [select],
  );
  const onFocusStep = useCallback((e: Ev) => setActive(e.id), []);

  if (!evs.length) return <div className="empty">The story starts when the crew speaks.</div>;
  // the active line survives snapshot updates while it is still listed
  const cur = evs.find((e) => e.id === activeId) ?? evs[0]!;

  const steps: ReactNode[] = [];
  let lastPh: string | null = null;
  for (const e of evs) {
    const p = phaseAt(d, e.bar);
    if (p !== lastPh) {
      lastPh = p;
      steps.push(
        <h3 className="chap" key={'h' + e.id}>
          {p}
        </h3>,
        <p className="muted" style={{ margin: '-4px 0 12px', fontSize: '13px' }} key={'b' + e.id}>
          {STORY_BLURB[p] ?? ''}
        </p>,
      );
    }
    steps.push(<StoryStep key={e.id} d={d} e={e} on={e.id === cur.id} cards={bySeq.get(e.seq)} onPick={onPick} onFocusStep={onFocusStep} />);
  }

  return (
    <div className="story">
      <div className="storypin" ref={pinRef}>
        <Pin d={d} bar={cur.bar} ov={cur.ov || ''} />
      </div>
      <div className="storysteps" ref={listRef}>
        {steps}
        {d.pending && callCard ? <div style={{ marginTop: '12px' }}>{callCard}</div> : null}
        <div style={{ height: '30vh' }} />
      </div>
    </div>
  );
}
