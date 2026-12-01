/** Workspace settings: preferences and developer tools. */
import { useState, type FormEvent } from 'react';
import { api, type Schemas } from '../../../src/api/client';
import { copy } from '../../../src/copy';
import { toast } from '../../../src/shell/toast';
import { useStore } from '../../../src/state/store';
import { Button, Input, LinkButton, PageHead, Panel, Row, Select } from '../../design/primitives';
import { FieldH, Opts, Wait, errorMessage, exportActivity } from './shared';

const t = copy.settings;

/** "kite, aapl" -> ["KITE","AAPL"]; blank separators ignored, duplicates dropped. */
const parseWatchlist = (text: string): string[] => [...new Set(text.split(/[\s,]+/).map((s) => s.trim().toUpperCase()).filter(Boolean))];

function PrefsForm({ prefs }: { prefs: Schemas['Preferences'] }) {
  const { refetch } = useStore();
  const [busy, setBusy] = useState(false);
  const [nameError, setNameError] = useState<string>();
  const [saveError, setSaveError] = useState<string>();

  const save = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    const workspace_name = String(form.get('workspace')).trim();
    if (!workspace_name) {
      setNameError(t.needName);
      return toast(t.needName);
    }
    setNameError(undefined);
    setSaveError(undefined);
    const next: Schemas['Preferences'] = {
      workspace_name,
      timezone: form.get('tz') as Schemas['Preferences']['timezone'],
      density: form.get('density') as Schemas['Preferences']['density'],
      show_exposure_alerts: form.has('alerts'),
      watchlist: parseWatchlist(String(form.get('watchlist') ?? '')),
    };
    setBusy(true);
    try {
      await api.putPreferences({}, next);
      toast(copy.common.saved);
      await refetch(['prefs', 'activity', 'me']);
    } catch (error) {
      setSaveError(errorMessage(error));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form className="ra-form" onSubmit={save} noValidate>
      <div className="ra-cols">
        <FieldH label={t.workspace} error={nameError}>
          <Input name="workspace" defaultValue={prefs.workspace_name} required maxLength={50} aria-invalid={!!nameError} onChange={() => setNameError(undefined)} />
        </FieldH>
        <FieldH label={t.tz} help="Times in the activity log and receipts use this zone.">
          <Select name="tz" defaultValue={prefs.timezone}>
            <Opts options={t.timezones} />
          </Select>
        </FieldH>
        <FieldH label={t.density} help="Compact fits more rows on screen.">
          <Select name="density" defaultValue={prefs.density}>
            <Opts options={t.densities} />
          </Select>
        </FieldH>
        <FieldH label="Watchlist" help="Symbols separated by commas or spaces.">
          <Input name="watchlist" defaultValue={prefs.watchlist.join(', ')} placeholder="KITE, AAPL" autoCapitalize="characters" />
        </FieldH>
      </div>
      <label className="ra-check">
        <input name="alerts" type="checkbox" defaultChecked={prefs.show_exposure_alerts} />
        {t.alerts}
      </label>
      {saveError ? (
        <p className="ra-err" role="alert">
          {saveError}
        </p>
      ) : null}
      <div className="d-actions" style={{ justifyContent: 'flex-start', marginTop: 0 }}>
        <Button type="submit" kind="primary" busy={busy}>
          {t.save}
        </Button>
      </div>
    </form>
  );
}

export default function SettingsScreen() {
  const { prefs, activity, errors } = useStore();
  return (
    <div className="ra-page">
      <PageHead title="Workspace settings" lede={t.sub} />
      <div className="ra-cols" style={{ gridTemplateColumns: 'repeat(auto-fit, minmax(300px, 1fr))', alignItems: 'start' }}>
        <Panel title={t.general}>
          <Wait data={prefs} error={errors.prefs}>
            {(p) => (
              // remounted when the saved values change, so the uncontrolled fields follow them
              <PrefsForm key={JSON.stringify([p.workspace_name, p.timezone, p.density, p.show_exposure_alerts, p.watchlist])} prefs={p} />
            )}
          </Wait>
        </Panel>
        <Panel title={t.developer}>
          <Row l={t.schema} r={t.schemaValue} />
          <Row l={t.store} r={t.storeValue} />
          <Row l={t.events} r={activity?.length ?? copy.common.dash} />
          <div className="d-actions" style={{ justifyContent: 'flex-start', flexWrap: 'wrap' }}>
            <Button onClick={() => void exportActivity()}>{t.export}</Button>
            <LinkButton href="#audit">{t.log}</LinkButton>
          </div>
        </Panel>
      </div>
    </div>
  );
}
