/** The caption with previous/next event, and the scrub slider with play, speed and "Jump to latest" (mock lines 921-923). */
import type { CSSProperties, ReactNode } from 'react';
import { clockAt } from '../ui/format';
import { agentColor, Icon } from '../ui/primitives';
import { N, pc, xp } from './geometry';
import type { Ev } from './data';

export function CaptionBar({
  body,
  canPrev,
  canNext,
  onStep,
}: {
  body: ReactNode;
  canPrev: boolean;
  canNext: boolean;
  onStep: (dir: -1 | 1) => void;
}) {
  return (
    <div className="caption">
      <div id="capBody" style={{ display: 'contents' }} aria-live="off">
        {body}
      </div>
      <div className="steps">
        <button
          type="button"
          className="rbtn"
          id="evPrev"
          data-do="evStep"
          data-arg="-1"
          aria-label="Previous event"
          disabled={!canPrev}
          onClick={() => onStep(-1)}
        >
          <Icon k="prev" />
        </button>
        <button
          type="button"
          className="rbtn"
          id="evNext"
          data-do="evStep"
          data-arg="1"
          aria-label="Next event"
          disabled={!canNext}
          onClick={() => onStep(1)}
        >
          <Icon k="next" />
        </button>
      </div>
    </div>
  );
}

interface Props {
  known: number;
  last: number;
  knownEvents: Ev[];
  playLabel: ReactNode;
  playDisabled: boolean;
  speed: number;
  /** a past bar is shown instead of the latest */
  away: boolean;
  newer: number;
  onScrub: (bar: number) => void;
  onPlay: () => void;
  onSpeed: () => void;
  onFollow: () => void;
}

export function Controls({
  known,
  last,
  knownEvents,
  playLabel,
  playDisabled,
  speed,
  away,
  newer,
  onScrub,
  onPlay,
  onSpeed,
  onFollow,
}: Props) {
  return (
    <div className="controls">
      <div className="scrubwrap">
        <div className="ticks" aria-hidden="true">
          {knownEvents.map((e) => (
            <i key={e.id} style={{ left: pc(xp(e.bar)), background: agentColor(e.role) }} />
          ))}
        </div>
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
          aria-valuetext={clockAt(last) + ' ET'}
          onChange={(e) => onScrub(Number(e.target.value))}
        />
      </div>
      <div className="ctlrow">
        <button type="button" className="playbtn" id="tplay" data-do="tplay" disabled={playDisabled} onClick={onPlay}>
          {playLabel}
        </button>
        <button
          type="button"
          className="rbtn"
          id="tspeed"
          data-do="tspeed"
          aria-label={'Playback speed ' + speed + '×'}
          onClick={onSpeed}
        >
          {speed + '×'}
        </button>
        <span className="meta">
          {clockAt(last)} ET · candle {last + 1} of {Math.min(known, 23) + 1}
        </span>
        {away ? (
          <button type="button" className="btn jump" id="tfollow" data-do="tfollow" onClick={onFollow}>
            Jump to latest{newer ? ' · ' + newer + ' new' : ''}
          </button>
        ) : null}
      </div>
    </div>
  );
}
