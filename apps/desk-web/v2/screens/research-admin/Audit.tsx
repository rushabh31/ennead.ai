/** Activity log with export. */
import { copy } from '../../../src/copy';
import { useStore } from '../../../src/state/store';
import { dt } from '../../../src/ui/format';
import { Button, Empty, PageHead, Panel, Pill, Table } from '../../design/primitives';
import { Wait, exportActivity } from './shared';

export default function AuditScreen() {
  const { activity, prefs, errors } = useStore();
  const tz = prefs?.timezone ?? 'UTC';
  return (
    <div className="ra-page">
      <PageHead
        title="Activity log"
        lede={copy.audit.sub}
        actions={<Button onClick={() => void exportActivity()}>{copy.audit.export}</Button>}
      />
      <Panel title={copy.audit.history} flush>
        <Wait data={activity} error={errors.activity} lines={6}>
          {(items) => {
            const [time, kind, event] = copy.audit.headers(tz);
            return items.length ? (
              <Table
                label={copy.audit.history}
                rows={items}
                rowKey={(a) => a.time + a.kind + a.message}
                columns={[
                  { key: 'time', header: time, cell: (a) => <span style={{ whiteSpace: 'nowrap' }}>{dt(a.time, tz)}</span> },
                  { key: 'kind', header: kind, cell: (a) => <Pill>{a.kind}</Pill> },
                  { key: 'msg', header: event, cell: (a) => a.message },
                ]}
              />
            ) : (
              <Empty>No activity yet. Saving preferences, testing a provider, running research or placing a paper order adds an event here.</Empty>
            );
          }}
        </Wait>
      </Panel>
    </div>
  );
}
