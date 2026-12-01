/** Reference `mandates()` (mock line 746): one tile per mandate with pause / resume and edit. */
import { useState } from 'react';
import type { Schemas } from '../api/client';
import { toast } from '../shell/toast';
import { useActions } from '../state/actions';
import { moneyStr } from '../ui/format';
import { Btn, EnvPill, Empty, Head, Notice, Pill, Row } from '../ui/primitives';
import { mandatePaused } from '../state/pause';
import { api, attempt, useBookData } from './book/data';
import { AUTHORITY, openMandateForm } from './book/MandateForm';

type Mandate = Schemas['Mandate'];

function Tile({ m, reload, accountPaused }: { m: Mandate; reload: () => Promise<void>; accountPaused: boolean }) {
  const [busy, setBusy] = useState(false);
  const actions = useActions();
  // "Pause all entries" is the account's pause: every mandate in the book then shows as paused, and resuming clears it
  const paused = mandatePaused(m, { paused: accountPaused });
  const draft = m.active_revision === null;
  const toggle = async () => {
    setBusy(true);
    const ok = await attempt(() =>
      accountPaused ? actions.setEntriesPaused(false) : api.setMandatePaused({ mandateId: m.mandate_id }, { paused: !m.paused }),
    );
    await reload();
    setBusy(false);
    if (ok) toast(paused ? 'Entries resumed' : 'New entries paused. Open positions keep their protection.');
  };
  return (
    <section className="card pad">
      <div className="actions">
        {draft ? <Pill>Draft</Pill> : <Pill cl={paused ? 'warn' : 'mint'}>{paused ? 'Paused' : 'Active'}</Pill>}
        <EnvPill />
      </div>
      <h2 style={{ margin: '12px 0 2px', fontSize: 18 }}>{m.name}</h2>
      <p className="muted" style={{ margin: '0 0 8px', fontSize: 13 }}>
        {m.strategy + ' · ' + AUTHORITY[m.authority]}
      </p>
      <Row l="Allocated capital" r={<span className="mono">{moneyStr(m.capital)}</span>} />
      <Row l="Planned loss per trade" r={<span className="mono">{moneyStr(m.planned_loss)}</span>} />
      <Row l="Gap stress limit" r={<span className="mono">{moneyStr(m.stress_limit)}</span>} />
      <Row l="Daily loss ceiling" r={<span className="mono">{moneyStr(m.daily_loss)}</span>} />
      <Row l="Daily model budget" r={<span className="mono">{moneyStr(m.daily_model_budget)}</span>} />
      <div className="formactions">
        <Btn label="Edit limits" action="mandate" arg={m.mandate_id} onClick={() => openMandateForm(m)} />
        <Btn
          label={paused ? 'Resume entries' : 'Pause new entries'}
          action="pause"
          style_={paused ? '' : 'danger'}
          arg={m.mandate_id}
          disabled={busy}
          onClick={toggle}
        />
      </div>
    </section>
  );
}

export default function MandatesScreen() {
  const { mandates, orders, errors, refetch } = useBookData(['mandates', 'summary', 'orders']);
  const reload = () => refetch(['mandates', 'summary', 'orders', 'activity']);
  return (
    <>
      <Head
        title={<em>Mandates</em>}
        sub="Capital allocations, authority and risk limits. The account risk engine sees their combined exposure."
        actions={<Btn label="Create mandate" action="mandate" style_="primary" onClick={() => openMandateForm()} />}
      />
      <div className="tiles">
        {!mandates ? (
          errors.mandates ? <Notice>{errors.mandates}</Notice> : <Empty>Loading…</Empty>
        ) : (
          mandates.map((m) => <Tile key={m.mandate_id} m={m} reload={reload} accountPaused={!!orders?.account.paused} />)
        )}
      </div>
    </>
  );
}
