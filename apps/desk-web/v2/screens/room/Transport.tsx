/** Clock control (pause, resume, speed, replay) and the candle scrubber, ported from the old tape panel. */
import { api, type Schemas } from '../../../src/api/client';
import { pauseReplay, setUi, startReplay, type Speed, type UiState } from '../../../src/room/uiState';
import { toast } from '../../../src/shell/toast';
import { clockAt } from '../../../src/ui/format';
import { Button } from '../../design/primitives';
import { IconNext, IconPause, IconPlay, IconPrev } from './icons';

const NEXT_SPEED: Record<Speed, Speed> = { 1: 2, 2: 4, 4: 1 };
export const errorMessage = (error: unknown): string => (error instanceof Error ? error.message : String(error));

interface Props {
  snapshot: Schemas['RunSnapshot'];
  ui: UiState;
  rank: number;
  finished: boolean;
  needsReview: boolean;
  onReview: () => void;
  onClock: (clock: Schemas['RunClock']) => void;
}

/** What the play control says and what the stream is doing, from the old tape panel. */
export function transportState(p: Pick<Props, 'snapshot' | 'ui' | 'finished' | 'needsReview'>) {
  const { run, clock } = p.snapshot;
  const aligned = p.ui.tapeRun === run.run_id;
  const replaying = aligned && p.ui.replaying;
  const pausedReplay = aligned && p.ui.pausedReplay;
  const streaming = !p.finished && !clock.paused && clock.awaiting !== 'approval';
  const playing = replaying || streaming;
  const label = playing ? 'Pause' : p.finished ? (pausedReplay ? 'Resume replay' : 'Replay session') : p.needsReview ? 'Review entry' : 'Start stream';
  const tag = pausedReplay ? 'Replay paused' : replaying ? 'Historical replay' : playing ? 'Streaming paper tape' : p.finished ? 'Session ended' : 'Paper stream paused';
  return { aligned, replaying, pausedReplay, streaming, playing, label, tag, speed: p.finished ? p.ui.speed : clock.speed };
}

export function Transport(p: Props) {
  const { run } = p.snapshot;
  const s = transportState(p);
  const control = (body: { action: 'pause' | 'resume' } | { action: 'speed'; speed: Speed }) =>
    api.controlRunClock({ runId: run.run_id }, body).then(p.onClock, (e) => toast(errorMessage(e)));

  const play = () => {
    if (p.finished) {
      if (s.replaying) pauseReplay();
      else startReplay(p.rank);
    } else if (s.streaming) void control({ action: 'pause' });
    else if (p.needsReview) {
      if (run.decision_id) p.onReview();
    } else void control({ action: 'resume' });
  };

  const changeSpeed = () => {
    const next = NEXT_SPEED[s.speed];
    setUi({ speed: next });
    if (!p.finished) void control({ action: 'speed', speed: next });
    else if (s.replaying) {
      const held = p.ui.inspect;
      pauseReplay();
      startReplay(p.rank);
      setUi({ inspect: held });
    }
  };

  return (
    <div className="rm-transport">
      <Button size="sm" kind={p.needsReview && !s.playing ? 'primary' : 'secondary'} onClick={play} data-tape="play">
        {s.playing ? <IconPause /> : <IconPlay />}
        {s.label}
      </Button>
      <Button size="sm" kind="ghost" aria-label="Change playback speed" onClick={changeSpeed} data-tape="speed">
        {s.speed + '×'}
      </Button>
      <span className="rm-tag" role="status">
        {s.tag}
      </span>
    </div>
  );
}

export function Scrubber({ end, i, shares }: { end: number; i: number; shares: number }) {
  const step = (by: number) => setUi({ inspect: Math.max(0, Math.min(end, i + by)) });
  return (
    <div className="rm-scrub">
      <Button kind="ghost" size="sm" aria-label="Previous candle" disabled={i === 0} onClick={() => step(-1)} data-tape="back">
        <IconPrev />
      </Button>
      <input aria-label="Inspect candle" type="range" min={0} max={end} value={i} onChange={(e) => setUi({ inspect: Number(e.target.value) })} />
      <Button kind="ghost" size="sm" aria-label="Next available candle" disabled={i === end} onClick={() => step(1)} data-tape="forward">
        <IconNext />
      </Button>
      <span className="rm-scrub-at">{clockAt(i) + ' ET · ' + shares + ' shares'}</span>
    </div>
  );
}
