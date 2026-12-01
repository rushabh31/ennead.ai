/**
 * A reasoning summary row (reference `thoughtHTML`) and the Live side card "What the crew is thinking" (`thinkCard`).
 * `t.text` is the server's envelope summary (or the no-model-call reason), shown as plain text with no rewriting.
 */
import { AGlyph, agentColor, Btn, Card } from '../../ui/primitives';
import { useTheme } from '../../theme';
import { gatewayName, ROLE_NAMES, type RoomData } from '../data';
import type { Thought } from './types';
import { busyRolesAt, thoughtsAt } from './viewData';

/** −1 the book's gateway, −2 you, else the crew role's full name. */
export const agentName = (d: Pick<RoomData, 'live'>, role: number): string =>
  role === -1 ? gatewayName(d.live) : role === -2 ? 'You' : (ROLE_NAMES[role] ?? 'Agent');

export function ThoughtRow({ d, t, withWho }: { d: RoomData; t: Thought; withWho: boolean }) {
  const { theme } = useTheme();
  return (
    <div className="thought">
      <AGlyph role={t.role} />
      <div>
        {withWho ? (
          <>
            <b style={{ color: agentColor(t.role, theme) }}>{agentName(d, t.role)}</b>{' '}
          </>
        ) : null}
        <span className="dim" style={{ fontSize: '11.5px' }}>
          {d.label(t.bar) + ' ET'}
        </span>
        <p>{t.text}</p>
      </div>
    </div>
  );
}

/** The thoughts of the roles working at `sh`, else the latest one. Nothing before the first thought. */
export function ThinkCard({ d, sh, onAllAgents }: { d: RoomData; sh: number; onAllAgents: () => void }) {
  const ts = thoughtsAt(d, sh);
  if (!ts.length) return null;
  const busy = new Set(busyRolesAt(d, sh));
  const live = [...busy].map((ro) => ts.filter((t) => t.role === ro).at(-1)).filter((t): t is Thought => !!t);
  const pick = live.length ? live : [ts.at(-1)!];
  return (
    <Card
      title="What the crew is thinking"
      sub={live.length ? 'Working right now' : 'Most recent'}
      action={<Btn label="All agents" action="roomView" style_="sm ghost" arg="team" onClick={onAllAgents} />}
    >
      <div className="pad" style={{ paddingTop: '2px', paddingBottom: '2px' }}>
        {pick.map((t) => (
          <ThoughtRow key={t.seq + '|' + t.role} d={d} t={t} withWho />
        ))}
      </div>
    </Card>
  );
}
