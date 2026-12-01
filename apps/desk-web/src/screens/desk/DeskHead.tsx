import { NewRunDialog } from '../../components/NewRunDialog';
import { copy } from '../../copy';
import { names } from '../../routes';
import { openDialog } from '../../shell/dialog';
import { useStore } from '../../state/store';
import { Btn, Head, LinkTo } from '../../ui/primitives';

export function DeskHead() {
  const { summary, unauthorized } = useStore();
  return (
    <Head
      title={names.desk}
      sub={summary?.session_label ?? (unauthorized ? copy.desk.sub : '')}
      actions={
        <>
          <LinkTo label={copy.desk.candles} route="room" />
          <Btn
            label={copy.desk.newRun}
            action="newRun"
            style_="primary"
            onClick={() => openDialog(copy.desk.newRunTitle, <NewRunDialog />)}
          />
        </>
      }
    />
  );
}
