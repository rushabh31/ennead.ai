/** Mandates (port of src/screens/mandates.tsx). */
import { useState } from 'react';
import { api, type Schemas } from '../../../src/api/client';
import { copy } from '../../../src/copy';
import { names } from '../../../src/routes';
import { attempt } from '../../../src/screens/f1/shared';
import { useStore } from '../../../src/state/store';
import { Button, Money, PageHead, Panel, Pill, Row } from '../../design/primitives';
import { EmptyNote, Waiting } from './common';
import { MandateForm } from './MandateForm';

const t = copy.mandates;
type Mandate = Schemas['Mandate'];

function Tile({ m, onEdit }: { m: Mandate; onEdit: (m: Mandate) => void }) {
  const { refetch } = useStore();
  const [busy, setBusy] = useState(false);
  const draft = m.active_revision === null;
  const toggle = async () => {
    setBusy(true);
    await attempt(() => api.setMandatePaused({ mandateId: m.mandate_id }, { paused: !m.paused }));
    await refetch(['mandates', 'summary', 'activity']);
    setBusy(false);
  };
  return (
    <Panel>
      <div className="w-between">
        <Pill tone={draft ? 'neutral' : m.paused ? 'plan' : 'live'}>{draft ? t.draft : m.paused ? t.paused : t.active}</Pill>
        <span className="w-sub">{copy.mandateForm.authorities[m.authority]}</span>
      </div>
      <h2 className="w-card-title">{m.name}</h2>
      <p className="w-sub" style={{ marginBottom: 'var(--s-3)' }}>
        {m.strategy}
      </p>
      <Row l={t.capital} r={<Money value={m.capital} />} />
      <Row l={t.loss} r={<Money value={m.planned_loss} />} />
      <Row l={t.stress} r={<Money value={m.stress_limit} />} />
      <div className="w-actions">
        <Button onClick={() => onEdit(m)}>{t.edit}</Button>
        <Button busy={busy} onClick={toggle}>
          {m.paused ? t.resume : t.pause}
        </Button>
      </div>
    </Panel>
  );
}

export function Mandates() {
  const { mandates, errors } = useStore();
  const [editing, setEditing] = useState<{ mandate?: Mandate } | null>(null);
  return (
    <>
      <PageHead
        title={names.mandates}
        lede={t.sub}
        actions={
          <Button kind="primary" onClick={() => setEditing({})}>
            {t.create}
          </Button>
        }
      />
      <Waiting data={mandates} error={errors.mandates} lines={4}>
        {(list) =>
          list.length ? (
            <div className="w-cards">
              {list.map((m) => (
                <Tile key={m.mandate_id} m={m} onEdit={(mm) => setEditing({ mandate: mm })} />
              ))}
            </div>
          ) : (
            <Panel>
              <EmptyNote>No mandates yet. Create one to give the agents a capital allocation, risk limits and an authority level.</EmptyNote>
            </Panel>
          )
        }
      </Waiting>
      <MandateForm key={editing?.mandate?.mandate_id ?? 'new'} mandate={editing?.mandate} open={!!editing} onClose={() => setEditing(null)} />
    </>
  );
}
