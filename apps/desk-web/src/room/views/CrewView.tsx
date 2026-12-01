/**
 * Agent Room · Crew view (reference `teamMarkup`): the five stages with one card per agent, the handoff links, the
 * replay scrub, the selected agent's panel, the live commentary and the handoffs list. Thoughts, handoffs, states
 * and titles are server data; the selection is `useUi().crewSel` (C's ui state).
 */
import { useMemo, useRef, type CSSProperties } from 'react';
import { AGlyph, agentColor } from '../../ui/primitives';
import { useTheme } from '../../theme';
import { SHORT_ROLE, type RoomData } from '../data';
import { pc } from '../geometry';
import { Transcript } from '../Transcript';
import { setUi, useUi } from '../uiState';
import { AgentPanel } from './AgentPanel';
import { CREW_COLS, CREW_WORD } from './copy';
import { CrewLinks } from './CrewLinks';
import { crewEdges } from './crewRoute';
import { useCrewLinks } from './useCrewLinks';
import { crewStateAt, handoffsAt, thoughtsAt, useRunEvidence } from './viewData';

export interface CrewViewProps {
  d: RoomData;
  /** the run clock (d.rank) */
  known: number;
  /** the shown bar (replay or clock) */
  sh: number;
  replaying: boolean;
  onScrub: (bar: number) => void;
  onFollow: () => void;
  /** the Room's phase handler: show that bar (or follow when it is the clock) */
  onPhase: (bar: number) => void;
  feedOpen: number | null;
  feedHot: number | null;
  onFeedOpen: (id: number) => void;
}

/** Select a Crew card (null: all agents). */
export const setCrewSel = (crewSel: number | null) => setUi({ crewSel });

const shortName = (role: number): string => (role === -1 ? 'Gateway' : role === -2 ? 'You' : (SHORT_ROLE[role] ?? 'Agent'));

const CHECK = (
  <svg width="12" height="12" viewBox="0 0 24 24" aria-hidden="true">
    <path d="M5 12l5 5 9-10" fill="none" stroke="currentColor" strokeWidth="2.6" strokeLinecap="round" strokeLinejoin="round" />
  </svg>
);

const youRow = (title: string, verb: 'flatten' | 'approved' | 'declined'): boolean =>
  verb === 'flatten' ? /^(you )?flatten/i.test(title) : new RegExp('^(you )?' + verb + '\\b', 'i').test(title);

export function CrewView({ d, sh, replaying, onScrub, onFollow, onPhase, feedOpen, feedHot, onFeedOpen }: CrewViewProps) {
  const { theme } = useTheme();
  const sel = useUi().crewSel;
  const all = handoffsAt(d, sh);
  const ts = thoughtsAt(d, sh);
  const evs = d.events.filter((e) => e.bar <= sh);
  const last = Math.max(0, Math.min(sh, d.bars.length - 1));
  const t = d.label;
  const edges = useMemo(() => crewEdges(all), [all.map((h) => h.seq + ':' + h.bar).join(',')]);
  const flowRef = useRef<HTMLDivElement>(null);
  const geo = useCrewLinks(flowRef, edges, sel);
  const seq = d.snap.last_seq ?? null;
  const evidence = useRunEvidence(d.runId, replaying ? sh : undefined, { seq, enabled: sel !== null, environment: d.live ? 'live' : 'paper' });

  const say = (role: number): string => {
    if (role === -2) {
      const you = evs.filter((e) => e.role === -2);
      const flat = you.find((e) => youRow(e.title, 'flatten'));
      const approved = you.find((e) => youRow(e.title, 'approved'));
      const declined = you.find((e) => youRow(e.title, 'declined'));
      const decided = d.decisionBar !== null && sh >= d.decisionBar;
      if (d.pending && decided) return 'The crew is waiting for your call.';
      if (d.auto) return 'Not needed. The mandate allows automatic execution.';
      if (flat) return 'You flattened the position at ' + t(flat.bar) + '.';
      if (approved) return 'You approved the order at ' + t(approved.bar) + '.';
      if (declined || (d.status === 'Declined' && decided)) return 'You declined. Nothing was sent.';
      return 'Nothing needs you yet.';
    }
    const th = ts.filter((x) => x.role === role).at(-1);
    if (th) return th.text;
    const e = evs.filter((x) => x.role === role).at(-1);
    return e ? e.title + '.' : 'Not involved yet.';
  };

  const node = (role: number) => {
    const s = crewStateAt(d, role, sh);
    const busy = s === 'think' || s === 'tool' || s === 'wait';
    const on = sel === role;
    return (
      <button
        key={role}
        type="button"
        className={'cnode ' + (busy ? 'busy ' : '') + (s === 'queued' ? 'off ' : '') + (on ? 'sel' : '')}
        style={{ '--c': agentColor(role, theme) } as CSSProperties}
        data-node={String(role)}
        data-do="teamNode"
        data-arg={String(role)}
        aria-pressed={on}
        onClick={() => setCrewSel(on ? null : role)}
      >
        <span className="chead">
          <AGlyph role={role} />
          <span className="cname">
            <b>{shortName(role)}</b>
            <span className="cst">
              {s === 'done' ? CHECK : <i />}
              {CREW_WORD[s]}
            </span>
          </span>
        </span>
        <span className="csay">{say(role)}</span>
      </button>
    );
  };

  const list = (sel == null ? all : all.filter((e) => e.from === sel || e.to === sel)).slice().reverse();
  const latest = all.at(-1);
  const N = d.slots;

  return (
    <>
      <section className="card" aria-label="Crew" style={{ marginBottom: '16px' }}>
        <div className="cardhead">
          <div>
            <h2>How the crew is working</h2>
            <small>
              {'Work moves through five stages. Each card shows what that agent is thinking as of ' +
                t(last) +
                ' ET. Select one for its reasoning and evidence.'}
            </small>
          </div>
          <div className="legend">
            <span>
              <i style={{ width: '18px', borderTop: '2px solid var(--accent)' }} />
              Latest handoff
            </span>
            <span>
              <i style={{ width: '18px', borderTop: '2px dashed var(--amber)' }} />
              Disagreement
            </span>
          </div>
        </div>
        <div className="cscroll">
          <div className="cflow" id="cflow" ref={flowRef}>
            <CrewLinks geo={geo} />
            {CREW_COLS.map(([title, roles], i) => (
              <div className="ccol" key={title}>
                <div className="cstage">
                  <span>{i + 1}</span>
                  {title}
                </div>
                <div className="cstack">{roles.map(node)}</div>
              </div>
            ))}
          </div>
        </div>
        <div className="controls">
          {d.wall ? null : (
            <div className="scrubwrap" style={{ marginRight: 0 }}>
              <label htmlFor="scrub" className="sr">
                Replay position
              </label>
              <input
                className="scrub"
                id="scrub"
                type="range"
                min={0}
                max={N - 1}
                step={1}
                value={last}
                style={{ '--p': pc((last / (N - 1)) * 100) } as CSSProperties}
                aria-valuetext={t(last) + ' ET'}
                onChange={(e) => onScrub(Number(e.target.value))}
              />
            </div>
          )}
          <div className="ctlrow">
            <span className="meta" style={{ margin: 0 }}>
              {t(last) +
                ' ET · ' +
                all.length +
                ' handoff' +
                (all.length === 1 ? '' : 's') +
                ' so far' +
                (latest ? ' · latest: ' + shortName(latest.from) + ' → ' + shortName(latest.to) + ', ' + latest.label.toLowerCase() : '')}
            </span>
            {replaying ? (
              <button type="button" className="btn jump" id="tfollow" data-do="tfollow" onClick={onFollow}>
                Jump to latest
              </button>
            ) : null}
          </div>
        </div>
      </section>
      <div className="crewbot">
        <div className="stack">
          {sel != null ? (
            <AgentPanel d={d} sh={sh} role={sel} cards={evidence.loading ? undefined : evidence.cards} runSource={evidence.runSource} onAllAgents={() => setCrewSel(null)} />
          ) : null}
          <section className="card" aria-label="Live commentary">
            <div className="cardhead">
              <div>
                <h2>Live commentary</h2>
                <small>Every line the crew said, newest first. Click a line for the evidence behind it.</small>
              </div>
            </div>
            <div className="feedwrap" id="feedList">
              <Transcript d={d} sh={sh} filter={null} open={feedOpen} hot={feedHot} onOpen={onFeedOpen} />
            </div>
          </section>
        </div>
        <div className="stack">
          <section className="card" aria-label="Handoffs">
            <div className="cardhead">
              <div>
                <h2>{sel == null ? 'Handoffs' : 'Handoffs through ' + shortName(sel)}</h2>
                <small>Newest first. Click one to jump to that moment.</small>
              </div>
            </div>
            {list.length ? (
              list.map((e) => (
                <button key={e.seq + ':' + e.from + '>' + e.to} type="button" className="hand" data-do="phase" data-arg={String(e.bar)} onClick={() => onPhase(e.bar)}>
                  <span className="dim" style={{ fontSize: '12px', paddingTop: '4px' }}>
                    {t(e.bar)}
                  </span>
                  <span style={{ display: 'inline-flex', alignItems: 'center', gap: '4px' }}>
                    <AGlyph role={e.from} cls="xs" />
                    <span className="dim">→</span>
                    <AGlyph role={e.to} cls="xs" />
                  </span>
                  <span>
                    <b>{e.label}</b>{' '}
                    {e.tension ? (
                      <span className="sev" style={{ background: 'var(--amber-bg)', color: 'var(--amber-t)' }}>
                        Disagreement
                      </span>
                    ) : null}
                    <span className="muted" style={{ display: 'block', fontSize: '12.5px' }}>
                      {e.detail ?? ''}
                    </span>
                  </span>
                </button>
              ))
            ) : (
              <div className="empty">No handoffs yet at this point in the run.</div>
            )}
          </section>
        </div>
      </div>
    </>
  );
}
