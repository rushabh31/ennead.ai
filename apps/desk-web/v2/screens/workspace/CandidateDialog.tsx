/** The candidate inspector (port of the `candidate` dialog in src/screens/f1/candidates.tsx). */
import { api, type Schemas } from '../../../src/api/client';
import { copy } from '../../../src/copy';
import { useUi } from '../../../src/room/uiState';
import { attempt, openRun } from '../../../src/screens/f1/shared';
import { useStore } from '../../../src/state/store';
import { dt } from '../../../src/ui/format';
import { Actions, Button, Dialog, formatUsd, Money, Pill, Row } from '../../design/primitives';

export type Candidate = Schemas['Candidate'];
const t = copy.candidate;

export const score = (v: string | null | undefined) => (v === null || v === undefined ? null : Number(v) + copy.opportunities.bp);
const amount = (v: unknown) => (v === null || v === undefined ? t.unavailable : formatUsd(String(v)));
export const stateTone = (c: Candidate) => (c.state === 'Eligible' ? 'live' : 'neutral');

function Details({ c }: { c: Candidate }) {
  const { candidates, prefs } = useStore();
  const inputs = (c.inputs ?? {}) as Record<string, unknown>;
  const text = (v: unknown) => (v === null || v === undefined || v === '' ? t.unavailable : String(v));
  const asOf = (inputs.as_of as string | undefined) ?? candidates?.as_of;
  const others = c.pairs.filter((p) => p.strategy_version !== c.strategy_version);
  return (
    <details className="w-details">
      <summary>{t.details}</summary>
      <Row l={t.lower} r={amount(c.edge)} />
      <Row l={t.es} r={amount(c.tail)} />
      <Row l={t.lambda} r={text(inputs.lambda)} />
      <Row l={t.capital} r={amount(inputs.reserved_capital)} />
      <Row l={t.spread} r={text(inputs.spread_bp)} />
      <Row l={t.asOf} r={asOf ? dt(asOf, prefs?.timezone) : t.unavailable} />
      <Row l={t.exclusion} r={c.rejection_code ?? t.none} />
      <Row l={t.others} r={others.length || t.none} />
      <Row l={t.trigger} r={candidates?.next_trigger ?? t.unavailable} />
      <h3>{t.evaluated}</h3>
      {c.pairs.map((p) => (
        <Row key={p.strategy_version} l={p.strategy} r={[score(p.score) ?? t.excluded, p.state, p.rejection_code].filter(Boolean).join(' · ')} />
      ))}
    </details>
  );
}

export function CandidateDialog({ sym, onClose }: { sym: string | null; onClose: () => void }) {
  const { candidates, prefs, runs, refetch } = useStore();
  const selected = useUi().runId;
  const c = sym ? candidates?.items.find((v) => v.sym === sym) : undefined;
  const watched = sym ? (prefs?.watchlist.includes(sym) ?? false) : false;
  const toggle = async () => {
    if (!prefs || !sym) return;
    const watchlist = watched ? prefs.watchlist.filter((s) => s !== sym) : [...prefs.watchlist, sym];
    if (await attempt(() => api.putPreferences({}, { ...prefs, watchlist }))) await refetch(['prefs']);
  };
  return (
    <Dialog open={!!c} title={c ? c.sym + ' · ' + c.name : ''} onClose={onClose}>
      {c ? (
        <>
          <div className="w-inline">
            <Pill tone={stateTone(c)}>{c.state}</Pill>
            <Pill tone="plan">{t.research}</Pill>
          </div>
          <h3 style={{ marginTop: 'var(--s-4)', fontSize: 'var(--t-lg)' }}>{c.strategy + ' v' + c.v}</h3>
          <p style={{ margin: 'var(--s-2) 0 var(--s-3)', maxWidth: '65ch' }}>{c.why}</p>
          <Row l={t.payoff} r={c.edge === null ? t.unavailable : <Money value={c.edge} />} />
          <Row l={t.tail} r={c.tail === null ? t.unavailable : <Money value={c.tail} />} />
          <Row l={t.score} r={score(c.score) ?? t.excluded} />
          <Row l={t.horizon} r={c.horizon ?? t.horizonDefault} />
          <div style={{ marginTop: 'var(--s-3)' }}>
            <Details c={c} />
          </div>
          <Actions>
            <Button onClick={toggle} disabled={!prefs}>
              {watched ? t.unwatch : t.watch}
            </Button>
            {c.sym === 'KITE' && runs?.length ? (
              <Button kind="primary" onClick={() => openRun(selected ?? runs[0]!.run_id)}>
                {t.trace}
              </Button>
            ) : null}
          </Actions>
        </>
      ) : null}
    </Dialog>
  );
}
