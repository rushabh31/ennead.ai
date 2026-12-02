/** Prototype `brokers`: three tiles and the broker form (agents/BrokerForm). */
import { useLoad } from '../state/hooks';
import { useStore } from '../state/store';
import { Badge, Btn, Head, Pill, Row } from '../ui/primitives';
import { useAgentsStore } from './agents/data';
import { openBroker } from './agents/BrokerForm';
import { waiting } from './common';

const INITIALS = { simulator: 'LS', alpaca: 'AL', robinhood_mcp: 'RH' } as const;

export default function Brokers() {
  const { connections, errors } = useAgentsStore();
  useLoad(['connections']);
  const real = useStore().summary?.workspace_kind === 'real';
  return (
    <>
      <Head
        title={
          <>
            Broker <em>connections</em>
          </>
        }
        sub="Choose the execution source for paper trading or review a live integration."
      />
      <div className="tiles">
        {connections ? (
          connections.map((c, i) => {
            const simulator = c.broker === 'simulator';
            return (
              <section className="card pad" key={c.connection_id}>
                <Badge t={INITIALS[c.broker]} i={i} />
                <h2 style={{ margin: '12px 0 2px', fontSize: 17 }}>{c.name}</h2>
                <p className="muted" style={{ margin: '0 0 8px', fontSize: 13 }}>
                  {c.subtitle}
                </p>
                <Row l="Status" r={<Pill cl={simulator ? 'mint' : ''}>{c.status_label}</Pill>} />
                <Row l="Execution" r={c.execution_label} />
                <div className="formactions">
                  <Btn label={simulator ? 'Inspect simulator' : 'Configure integration'} action="broker" arg={c.name} onClick={() => openBroker(c, real)} />
                </div>
              </section>
            );
          })
        ) : (
          <section className="card pad">{waiting(errors.connections)}</section>
        )}
      </div>
    </>
  );
}
