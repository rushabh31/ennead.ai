/** Prototype `providers`: connection tiles, "Check fixture", and the provider form (agents/ProviderForm). */
import { api, type Schemas } from '../api/client';
import { toast } from '../shell/toast';
import { useLoad } from '../state/hooks';
import { Badge, Btn, Head, Notice, Pill, Row } from '../ui/primitives';
import { useAgentsStore } from './agents/data';
import { openProviderForm } from './agents/ProviderForm';
import { sessionKeyLoaded } from './agents/rules';
import { toastError, waiting } from './common';

export default function Providers() {
  const { providers, refetch, errors } = useAgentsStore();
  useLoad(['providers']);

  const probe = async (p: Schemas['Provider']) => {
    if (p.credential === 'session' && !sessionKeyLoaded(p)) {
      openProviderForm(p);
      return toast('Re-enter a session demo key first.');
    }
    try {
      const checked = await api.probeProvider({ providerId: p.id });
      // only fixture providers are checked in this call; others wait for the research worker
      if (checked.credential !== 'fixture' && checked.last_check?.status === 'queued') toast('Provider check queued');
      else if (checked.verified) toast('Fixture configuration check passed');
      else toast('Provider check did not pass');
      await refetch(['providers', 'activity']);
    } catch (error) {
      toastError(error);
    }
  };

  return (
    <>
      <Head
        title={
          <>
            Providers <em>&amp; API</em>
          </>
        }
        sub="Model endpoints and credential references used by the agent harness."
        actions={<Btn label="Add provider" action="provider" style_="primary" onClick={() => openProviderForm()} />}
      />
      <Notice>
        Connections are stored by the local desk. Use a vault reference or a temporary session key held in server memory.
        Connection checks validate the fixture configuration offline.
      </Notice>
      <div className="tiles">
        {providers ? (
          providers.map((p, i) => (
            <section className="card pad" key={p.id}>
              <div className="row" style={{ paddingTop: 0 }}>
                <Badge t={p.type.slice(0, 2).toUpperCase()} i={i} />
                <Pill cl={p.verified ? 'mint' : 'warn'}>{p.verified ? 'Fixture verified' : 'Untested'}</Pill>
              </div>
              <h2 style={{ margin: '10px 0 0', fontSize: 16 }}>{p.name}</h2>
              <small className="dim">{p.type + ' · ' + p.endpoint}</small>
              <Row l="Model catalog" r={p.models.length + ' model' + (p.models.length === 1 ? '' : 's')} />
              <Row l="Assigned roles" r={String(p.assigned_roles)} />
              <Row l="Credential" r={p.credential_label} />
              <div className="formactions">
                <Btn label="Edit connection" action="provider" arg={p.id} onClick={() => openProviderForm(p)} />
                <Btn label="Check fixture" action="probe" arg={p.id} onClick={() => void probe(p)} />
              </div>
            </section>
          ))
        ) : (
          <section className="card pad">{waiting(errors.providers)}</section>
        )}
      </div>
    </>
  );
}
