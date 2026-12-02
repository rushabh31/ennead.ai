/** Activity log. Reference `audit()` (line 761). */
import { useStore } from '../state/store';
import { dt } from '../ui/format';
import { Btn, Card, Empty, Head, Notice, Pill, Table } from '../ui/primitives';
import { exportActivity } from './admin/export';

export default function Audit() {
  const { activity, prefs, errors, mode: env, summary } = useStore();
  const tz = prefs?.timezone ?? 'UTC';
  return (
    <>
      <Head
        title={
          <>
            Activity <em>log</em>
          </>
        }
        sub={
          env === 'live'
            ? 'Workspace configuration changes and paper and live trading events.'
            : summary?.workspace_kind === 'real'
              ? 'Workspace configuration changes and trading events.'
              : 'Workspace configuration changes and simulated trading events.'
        }
        actions={<Btn label="Export JSON" action="exportAudit" onClick={() => void exportActivity()} />}
      />
      <Card title="Event history">
        {activity ? (
          <Table
            headers={['Time · ' + tz, 'Category', 'Event']}
            rows={activity.slice(0, 200).map((a) => [<span className="mono dim">{dt(a.time, tz)}</span>, <Pill>{a.kind}</Pill>, a.message])}
          />
        ) : errors.activity ? (
          <Notice>{errors.activity}</Notice>
        ) : (
          <Empty>Loading…</Empty>
        )}
      </Card>
    </>
  );
}
