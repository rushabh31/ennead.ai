/** Workspace settings. Reference `settings()` (line 760); no "Reset workspace". */
import { type FormEvent } from 'react';
import { apiX } from '../api/client';
import type { Preferences } from '../api/types';
import { toast } from '../shell/toast';
import { SAVED } from './common';
import { useRefreshOnMove } from '../state/hooks';
import { useSharedRead } from '../state/reads';
import { useStore } from '../state/store';
import { useTheme } from '../theme/theme';
import { Btn, Card, Empty, Field, Head, Input, LinkTo, Notice, Row, Select } from '../ui/primitives';
import { getHealth } from './admin/data';
import { exportActivity } from './admin/export';

const ZONES = ['UTC', 'America/New_York', 'Europe/London', 'Asia/Kolkata'];

export default function Settings() {
  const { prefs, activity, errors } = useStore();
  const store = useStore();
  const { theme } = useTheme();
  // the schema version does not change while the desk runs; the event count is re-read when the log grows
  const health = useSharedRead('health', getHealth, Infinity);
  const schema = health.data ? 'Fixture v' + health.data.schema_version : undefined;
  const count = useSharedRead('activity-total', () => apiX.listActivity({ limit: 1 }));
  const total = count.data?.total ?? undefined;
  useRefreshOnMove(activity?.length, count.reload);

  const save = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    const workspace_name = String(form.get('workspace')).trim();
    if (!workspace_name) return toast('Enter a workspace name.');
    try {
      // theme and density persist together with the other preferences
      await apiX.putPreferences({
        ...prefs!,
        workspace_name,
        timezone: form.get('tz') as Preferences['timezone'],
        density: form.get('density') as Preferences['density'],
        show_exposure_alerts: form.has('alerts'),
        theme,
      });
      await store.refetch(['prefs', 'activity']);
      toast(SAVED);
    } catch (error) {
      toast((error as Error).message);
    }
  };

  return (
    <>
      <Head
        title={
          <>
            Workspace <em>settings</em>
          </>
        }
        sub="Preferences for this workspace."
      />
      <div className="panels">
        <Card title="General">
          {prefs ? (
            <form
              id="workspaceForm"
              className="pad"
              onSubmit={save}
              key={JSON.stringify([prefs.workspace_name, prefs.timezone, prefs.density, prefs.show_exposure_alerts])}
            >
              <Field label="Workspace name">
                <Input name="workspace" value={prefs.workspace_name} required maxLength={50} />
              </Field>
              <Field label="Activity timezone">
                <Select name="tz" options={ZONES} value={prefs.timezone} />
              </Field>
              <Field label="Table density">
                <Select name="density" options={['Comfortable', 'Compact']} value={prefs.density} />
              </Field>
              <label className="check">
                <input name="alerts" type="checkbox" defaultChecked={prefs.show_exposure_alerts} />
                Show open-exposure alerts on the Desk
              </label>
              <div className="formactions">
                <button type="submit" className="btn primary">
                  Save preferences
                </button>
              </div>
            </form>
          ) : errors.prefs ? (
            <Notice>{errors.prefs}</Notice>
          ) : (
            <Empty>Loading…</Empty>
          )}
        </Card>
        <Card title="Developer tools">
          <div className="pad">
            {/* the fixture schema version means nothing on a real workspace */}
            {store.summary?.workspace_kind === 'real' ? null : <Row l="Schema" r={schema ?? '—'} />}
            <Row l="Data store" r="Local PostgreSQL" />
            <Row l="Workspace events" r={String(total ?? activity?.length ?? '—')} />
            <div className="formactions">
              <Btn label="Export activity" action="exportAudit" onClick={() => void exportActivity()} />
              <LinkTo label="Activity log" route="audit" />
            </div>
          </div>
        </Card>
      </div>
    </>
  );
}
