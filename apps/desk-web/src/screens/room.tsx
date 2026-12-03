/** Owner: FE-ROOM. Route `room`: the Agent Room (mock `room`). */
import { copy } from '../copy';
import Room from '../room/Room';
import { names } from '../routes';
import { useStore } from '../state/store';
import { Empty, LinkTo } from '../ui/primitives';

export default function RoomScreen() {
  const { runs, summary } = useStore();
  // real desk 6.2 row 13: a real workspace with no run says what starts one; a demo workspace is unchanged
  if (summary?.workspace_kind === 'real' && runs?.length === 0)
    return (
      <Empty>
        {copy.deskStatus.roomEmpty} <LinkTo label={names.desk} route="desk" />
      </Empty>
    );
  return <Room />;
}
