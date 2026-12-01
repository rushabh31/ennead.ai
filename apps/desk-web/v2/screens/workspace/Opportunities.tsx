/** Opportunities (port of src/screens/opportunities.tsx and the candidates table). */
import { useState } from 'react';
import { copy } from '../../../src/copy';
import { names } from '../../../src/routes';
import { useSticky } from '../../../src/screens/f1/uiState';
import { useStore } from '../../../src/state/store';
import { Button, PageHead, Panel, Pill } from '../../design/primitives';
import { CandidateDialog, score, stateTone, type Candidate } from './CandidateDialog';
import { EmptyNote, RTable, Waiting } from './common';

const t = copy.opportunities;

export function CandidatesTable({ list, onInspect }: { list: Candidate[]; onInspect: (c: Candidate) => void }) {
  return (
    <RTable
      label={t.ranked}
      rowKey={(c) => c.sym}
      rows={list}
      columns={[
        {
          key: 'inst',
          header: t.headers[0],
          lead: true,
          cell: (c) => (
            <span>
              <span className="w-strong">{c.sym}</span> <span className="w-sub">{c.name}</span>
            </span>
          ),
        },
        { key: 'strategy', header: t.headers[1], cell: (c) => c.strategy },
        { key: 'score', header: t.headers[2], numeric: true, cell: (c) => score(c.score) ?? copy.common.dash },
        { key: 'state', header: t.headers[3], end: true, cell: (c) => <Pill tone={stateTone(c)}>{c.state}</Pill> },
        {
          key: 'inspect',
          header: <span className="d-sr">Action</span>,
          action: true,
          cell: (c) => (
            <Button size="sm" onClick={() => onInspect(c)} aria-label={t.inspect + ' ' + c.sym}>
              {t.inspect}
            </Button>
          ),
        },
      ]}
    />
  );
}

export function Opportunities() {
  const { candidates, prefs, errors } = useStore();
  const [filter, setFilter] = useSticky('filter');
  const [sym, setSym] = useState<string | null>(null);
  return (
    <>
      <PageHead title={names.opportunities} lede={t.sub} />
      <div className="w-tabs-wrap">
        <div className="w-seg" role="group" aria-label="Filter candidates">
          {t.filters.map((k) => (
            <button key={k} type="button" aria-pressed={k === filter} onClick={() => setFilter(k)}>
              {k}
            </button>
          ))}
        </div>
      </div>
      <Panel title={t.ranked} flush>
        <Waiting data={candidates} error={errors.candidates} lines={4}>
          {(o) => {
            const list = o.items.filter((c) => filter === 'All' || c.state === filter || (filter === 'Watchlist' && prefs?.watchlist.includes(c.sym)));
            return list.length ? <CandidatesTable list={list} onInspect={(c) => setSym(c.sym)} /> : <EmptyNote>{t.empty}</EmptyNote>;
          }}
        </Waiting>
      </Panel>
      <CandidateDialog sym={sym} onClose={() => setSym(null)} />
    </>
  );
}
