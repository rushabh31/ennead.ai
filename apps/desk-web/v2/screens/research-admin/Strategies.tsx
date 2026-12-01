/** Strategy library and the strategy card. */
import { useState } from 'react';
import { api, type Schemas } from '../../../src/api/client';
import { Button, Dialog, Empty, LinkButton, Notice, PageHead, Pill, Row, Skeleton } from '../../design/primitives';
import { Fact, Facts, useLoad } from './shared';

type Strategy = Schemas['StrategyVersion'];

/** Shows the listed version at once, then what the read of that version returns (if it succeeds). */
function StrategyCard({ listed }: { listed: Strategy }) {
  const id = listed.strategy_version_id;
  const version = useLoad(() => api.getStrategyVersion({ strategyVersionId: id }), [id]);
  const s = version.data ?? listed;
  return (
    <div style={{ display: 'grid', gap: 'var(--s-3)' }}>
      <div>
        <Pill tone="plan">Paper research</Pill>
      </div>
      <p>{s.description}</p>
      <div>
        <Row l="Instrument" r={s.instrument ?? '—'} />
        <Row l="Inputs" r={s.inputs} />
        <Row l="Invalidation" r={s.invalidation} />
        <Row l="Validation" r={s.validation} />
      </div>
      <div style={{ display: 'flex', gap: 'var(--s-2)' }}>
        <LinkButton href="#lab" kind="primary">
          Compare in evaluation lab
        </LinkButton>
      </div>
    </div>
  );
}

export default function StrategiesScreen() {
  const { data, error } = useLoad(() => api.listStrategyVersions({}), []);
  const [open, setOpen] = useState<Strategy | null>(null);
  return (
    <div className="ra-page">
      <PageHead title="Strategy library" lede="Compare versioned strategies and their evidence requirements." />
      {error ? <Notice tone="loss">{error}</Notice> : null}
      {data ? (
        data.items.length ? (
          <ul className="ra-list">
            {data.items.map((s) => (
              <li key={s.strategy_version_id} className="ra-item">
                <div className="ra-item-head">
                  <div>
                    <h2>{s.name}</h2>
                    <small>{'Version ' + s.version + ' · Research fixture'}</small>
                  </div>
                  <Pill tone="plan">{s.status}</Pill>
                </div>
                <Facts>
                  <Fact l="Horizon">{s.horizon}</Fact>
                  <Fact l="Observed score">{s.observed_score_bp == null ? '—' : Number(s.observed_score_bp) + ' bp'}</Fact>
                  {s.instrument ? <Fact l="Instrument">{s.instrument}</Fact> : null}
                </Facts>
                <div className="d-actions">
                  <Button onClick={() => setOpen(s)} aria-label={'Strategy card for ' + s.name + ' version ' + s.version}>
                    Strategy card
                  </Button>
                </div>
              </li>
            ))}
          </ul>
        ) : (
          <Empty>No strategies are published yet. Versioned strategies appear here once they are loaded into the workspace.</Empty>
        )
      ) : error ? null : (
        <Skeleton lines={4} />
      )}
      <Dialog open={!!open} title={open ? open.name + ' v' + open.version : ''} onClose={() => setOpen(null)}>
        {open ? <StrategyCard key={open.strategy_version_id} listed={open} /> : null}
      </Dialog>
    </div>
  );
}
