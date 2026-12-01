/** "Who ran on which model" (mock `agentTable`). */
import { go } from '../routes';
import { money } from '../ui/format';
import { AGlyph, Btn, Pill, Table } from '../ui/primitives';
import { ROLE_NAMES, type RoomData } from './data';

export function AgentTable({ d, known }: { d: RoomData; known: number }) {
  const rows = ROLE_NAMES.map((name, i) => {
    const rs = d.roleStates.find((r) => r.index === i);
    const pin = d.snap.run.profile_pins[i];
    const lane = d.lanes[i];
    const first = lane?.segs[0];
    const st = lane
      ? !first || first.start > known
        ? 'Queued'
        : known >= lane.done
          ? 'Complete'
          : 'Working'
      : rs?.phase === 'Complete'
        ? 'Complete'
        : rs?.swimlane_state === 'queued'
          ? 'Queued'
          : 'Working';
    const pending = <span className="dim">Pending</span>;
    const tin = rs?.input_tokens;
    const tout = rs?.output_tokens;
    return [
      <div key="a" className="listrow">
        <AGlyph role={i} />
        <strong>{name}</strong>
      </div>,
      <span key="m" className="mono" style={{ fontSize: '12.5px' }}>
        {rs?.model ?? pin?.model ?? ''}
      </span>,
      'v' + (rs?.profile_revision ?? pin?.revision ?? ''),
      <Pill key="s" cl={st === 'Complete' ? 'mint' : st === 'Working' ? 'info' : ''}>
        {st}
      </Pill>,
      st === 'Queued' || tin == null || tout == null
        ? pending
        : tin.toLocaleString('en-US') + ' / ' + tout.toLocaleString('en-US'),
      st === 'Queued' || rs?.cost == null ? pending : money(rs.cost),
      <Btn key="c" label="Change model" action="goModels" style_="sm" onClick={() => go('models')} />,
    ];
  });
  return (
    <details className="card" style={{ marginTop: 16 }}>
      <summary className="pad" style={{ color: 'var(--text)' }}>
        Who ran on which model in {d.displayId}
      </summary>
      <Table
        headers={['Agent', 'Model', 'Profile', 'Status', 'Tokens in / out', 'Cost', '']}
        rows={rows}
        numCols={[4, 5]}
      />
    </details>
  );
}
