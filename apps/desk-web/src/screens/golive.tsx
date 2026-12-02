/** Live access: five saved steps, then the typed GO LIVE. Reference `golive()` (lines 1076-1086). */
import { switchEnv } from '../shell/Nav';
import { useBookData } from '../state/book';
import { useBook } from '../theme/book';
import { Btn, Empty, Head, Notice } from '../ui/primitives';
import { copy } from '../copy';
import { useSharedRead } from '../state/reads';
import { getHealthReport, useLiveAccess } from './admin/data';
import { Stepper } from './admin/Stepper';

export default function GoLive() {
  const { data: access, error, reload } = useLiveAccess();
  const book = useBook();
  const data = useBookData();
  const exitsOnly = useSharedRead('health-report:live', getHealthReport, 15_000).data?.live?.mode === 'exits_only';
  const unlocked = !!access?.unlocked;
  // The server's reason is shown when something concrete holds the book shut: the operator flag, a revoke,
  // or an unlock that no longer carries (expired authority, a connection that is not Alpaca live). The
  // ordinary locked state is explained by the steps themselves.
  const blocked = access && !access.live_ready && access.blocked_reason && (!access.operator_enabled || !!access.revoked_at || unlocked);
  return (
    <>
      <Head
        title={
          <>
            Live <em>access</em>
          </>
        }
        sub="Paper and Live share every screen. These five checks decide whether the live book can trade. Each one is saved as you go."
        actions={unlocked && data.env !== 'live' ? <Btn label="Switch to Live" action="env" style_="primary" arg="live" onClick={() => switchEnv(book, 'live')} /> : null}
      />
      {blocked ? <Notice cls="warn">{access.blocked_reason}</Notice> : null}
      {exitsOnly ? <Notice cls="warn">{copy.shell.goLiveExitsOnly}</Notice> : null}
      {access ? <Stepper access={access} reload={reload} locked={exitsOnly} /> : error ? <Notice>{error}</Notice> : <Empty>Loading…</Empty>}
    </>
  );
}
