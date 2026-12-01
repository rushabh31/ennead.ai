/** Live commentary: one plain-language line per trace event, with time and agent. */
import type { Schemas } from '../../../src/api/client';
import { actor, ROLE_KEYS, type TapeEvent } from '../../../src/room/model';
import { setUi } from '../../../src/room/uiState';
import { clockAt } from '../../../src/ui/format';
import { Button, Empty, Label, Pill } from '../../design/primitives';

interface Props {
  events: TapeEvent[];
  chosen: TapeEvent | undefined;
  filter: number | null;
  following: boolean;
  pins: Schemas['ProfilePin'][];
  onHover: (bar: number | null) => void;
  onClearFilter: () => void;
}

export function Commentary({ events, chosen, filter, following, pins, onHover, onClearFilter }: Props) {
  const shown = (filter === null ? events : events.filter((e) => e.bar === filter)).slice().reverse();
  const pin = chosen && chosen.role >= 0 ? pins.find((p) => p.role === ROLE_KEYS[chosen.role]) : undefined;
  return (
    <section className="rm-commentary" aria-label="Live commentary">
      <header>
        <Label as="h2">Live commentary</Label>
        <span className="rm-head-actions">
          {filter !== null ? (
            <Button size="sm" kind="ghost" onClick={onClearFilter}>
              {`Showing ${clockAt(filter)} only · show all`}
            </Button>
          ) : null}
          <Button size="sm" kind="ghost" data-tape="follow" onClick={() => setUi({ inspect: null, selected: null })}>
            {following ? 'Following latest' : 'Follow latest'}
          </Button>
        </span>
      </header>
      {chosen ? (
        <div className="rm-inspect" aria-live="polite">
          <Pill>{chosen.kind}</Pill>
          <b>{chosen.title}</b>
          <span>{actor(chosen.role)}</span>
          <small>{chosen.role >= 0 ? (pin?.model ?? '') + ' · profile v' + (pin?.revision ?? '') : 'Source · Local broker simulator'}</small>
        </div>
      ) : null}
      {shown.length ? (
        <ol className="rm-feed" onMouseLeave={() => onHover(null)}>
          {shown.map((e) => (
            <li key={e.seq}>
              <button
                type="button"
                className="rm-line"
                data-picked={e === chosen || undefined}
                data-tape="event"
                onMouseEnter={() => onHover(e.bar)}
                onFocus={() => onHover(e.bar)}
                onBlur={() => onHover(null)}
                onClick={() => setUi({ inspect: e.bar, selected: e.seq })}
              >
                <time>{clockAt(e.bar)}</time>
                <span>
                  <b>{actor(e.role)}</b> · {e.detail}
                </span>
              </button>
            </li>
          ))}
        </ol>
      ) : (
        <Empty>{filter === null ? 'No agent or order events yet. The first note arrives when an agent finishes.' : 'No agent or order event on this candle.'}</Empty>
      )}
    </section>
  );
}
