/**
 * Owner: E (rulings §15). Mock `newRun` and the `runForm` submit: pick a mandate and a market snapshot, start the crew.
 * Beyond the reference: a Market run (wall clock, real quotes) on a symbol of the connection's market universe. Only a
 * Market run can ever route live; a recorded session never sends a live order.
 */
import { useRef, useState, type FormEvent } from 'react';
import { api, type Schemas } from '../api/client';
import { setUi } from '../room/uiState';
import { go } from '../routes';
import { openDialog } from '../shell/dialog';
import { toast } from '../shell/toast';
import { copy } from '../copy';
import { marketConnection, useMarketConnection, useUniverse } from '../state/connections';
import { useLoad } from '../state/hooks';
import { useStore, type Mode } from '../state/store';
import { nonce } from '../ui/format';
import { Btn, Empty, Field, LinkTo, Notice, Select } from '../ui/primitives';

export function openNewRun(): void {
  openDialog('Start a research run', <NewRunDialog />);
}

/** The reference's two "Market snapshot" options (rulings §13: no third option is shown). */
const FIXTURE_OPTIONS = ['Earnings session', 'Wide-spread session'] as const;

/**
 * The fixture an option starts for the selected mandate (rulings §13). "Earnings session" is the Target 2 session when
 * the mandate can run it (`runnable_fixtures` lists `earnings-session-t2`, a @5 mandate), else the original earnings
 * session (a @3 mandate, or a server that does not send the field). The server never substitutes a fixture.
 */
export function fixtureFor(option: string, mandate: Pick<Schemas['Mandate'], 'runnable_fixtures'> | undefined): Schemas['FixtureId'] {
  if (option === 'Wide-spread session') return 'wide-spread-session';
  return mandate?.runnable_fixtures?.includes('earnings-session-t2') ? 'earnings-session-t2' : 'earnings-session';
}

/** the "Price source" choice: a recorded session (the reference) or a Market run on the wall clock */
const SOURCES = [
  ['fixture', 'Recorded session'],
  ['market', 'Market · real quotes, wall clock'],
] as const;
type Source = (typeof SOURCES)[number][0];

/** The book's own Alpaca connection in a list (state/connections.ts; kept here for the callers that import it). */
export { marketConnection };

export function NewRunDialog() {
  const { mandates, refetch, errors, mode, summary, candidates } = useStore();
  // real desk row 14: a real workspace has no recorded sessions; every run is a Market run
  const real = summary?.workspace_kind === 'real';
  // the cached mandates serve the form at once; a failed read says so and offers a retry (it is also retried by itself)
  useLoad(['mandates']);
  const [pending, setPending] = useState(false);
  const [source, setSource] = useState<Source>('fixture');
  const attempt = useRef({ signature: '', key: '' });
  // the book's own Alpaca connection: the live book reads GET /v1/connections?environment=live
  const { connection } = useMarketConnection();
  const universe = useUniverse(connection?.connection_id, real || source === 'market');
  if (!mandates)
    return errors?.mandates ? (
      <>
        <Notice cls="bad">{errors.mandates}</Notice>
        <div className="formactions">
          <Btn label="Try again" action="retryMandates" onClick={() => void refetch(['mandates'])} />
        </div>
      </>
    ) : (
      <Empty>Loading…</Empty>
    );
  const market = real || source === 'market';
  const live = mode === 'live';
  // the shared read (state/connections.ts): a 429 or a server error is retried by itself and says when; only a refusal
  // that will not pass (a 404, a 403) stops the form
  const universeSymbols = universe.data?.symbols;
  // real: the symbols the crew watches (eligible in the newest scan) first, then the rest of the universe
  const watched = real ? (candidates?.items ?? []).filter((c) => c.state === 'Eligible').map((c) => c.sym) : [];
  const symbols = universeSymbols && real ? [...watched.filter((x) => universeSymbols.includes(x)), ...universeSymbols.filter((x) => !watched.includes(x))] : universeSymbols;
  const retrying = market && symbols === undefined && !!universe.error && !!universe.transient;
  const refused = market && symbols === undefined && !!universe.error && !universe.transient ? universe.error : undefined;
  const noSymbols = market && (!connection || (symbols !== undefined && symbols.length === 0));
  const loading = market && !!connection && symbols === undefined && !refused;

  const submit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const data = new FormData(e.currentTarget);
    const mandateId = String(data.get('mandate'));
    const symbol = market ? String(data.get('symbol') ?? '') : '';
    const fixture = market ? undefined : fixtureFor(String(data.get('fixture')), mandates.find((m) => m.mandate_id === mandateId));
    if (market && !symbol) return;
    // a retry of the same request reuses its key
    const signature = [mandateId, market ? 'market' : 'fixture', fixture ?? symbol].join('|');
    if (attempt.current.signature !== signature) attempt.current = { signature, key: nonce() };
    setPending(true);
    try {
      const common = { variant: 'full_team', pace_mode: 'stream', trigger: 'manual', seed: 42 } as const;
      // a market run carries no fixture (desk-api refuses one)
      const body: Schemas['StartRunRequest'] = market ? { ...common, run_source: 'market', symbol } : { ...common, fixture };
      const run = await api.startRun({ mandateId }, body, { idempotencyKey: attempt.current.key });
      setUi({
        runId: run.run_id,
        startedRunId: run.run_id,
        reload: Date.now(),
      });
      go('room');
      void refetch(['runs', 'summary', 'activity', 'candidates']);
      toast(run.status === 'Abstained' ? 'A research gate blocked the entry' : 'The crew is on it');
    } catch (error) {
      toast(error instanceof Error ? error.message : String(error));
      setPending(false);
    }
  };

  return (
    <form id="runForm" onSubmit={submit}>
      <Field label="Mandate">
        <Select
          name="mandate"
          options={mandates.map((m) => [m.mandate_id, m.name + (m.paused ? ' · Paused' : '')] as const)}
          value={mandates[0]?.mandate_id}
        />
      </Field>
      {real ? null : (
        <Field label="Price source">
          <Select name="source" options={SOURCES} value={source} onChange={(e) => setSource(e.target.value as Source)} />
        </Field>
      )}
      {market ? (
        symbols && symbols.length ? (
          <Field label="Symbol" help={connection ? `From the ${connection.name} ${connection.environment} market universe.` : undefined}>
            <Select name="symbol" options={symbols} value={symbols[0]} />
          </Field>
        ) : null
      ) : (
        <Field label="Market snapshot">
          <Select name="fixture" options={FIXTURE_OPTIONS} value="Earnings session" />
        </Field>
      )}
      {refused ? <Notice cls="bad">{refused}</Notice> : null}
      {retrying ? (
        <Notice>
          {universe.limited ? copy.common.readLimited(universe.retryIn ?? 1) : `${universe.error} Retrying in ${universe.retryIn ?? 1} s.`}
        </Notice>
      ) : null}
      {market && !connection ? (
        <>
          <Notice>
            {live
              ? 'The live book has no Alpaca connection yet. Choose it in Live access, step 1, then add its market symbols.'
              : 'The paper book has no Alpaca connection.'}
          </Notice>
          <div className="formactions">
            <LinkTo label={live ? 'Open Live access' : 'Open Broker connections'} route={live ? 'golive' : 'brokers'} />
          </div>
        </>
      ) : noSymbols && real ? (
        <>
          {/* real desk: the crew fills the universe from its scan; the Desk status card says when */}
          <Notice>{copy.deskStatus.newRunNoSymbols}</Notice>
          <div className="formactions">
            <LinkTo label="Open the Desk" route="desk" />
          </div>
        </>
      ) : noSymbols ? (
        <>
          <Notice>
            {`No symbols in the market universe yet. Add the symbols Market runs may trade on Broker connections, in the ${live ? 'live' : 'paper'} Alpaca integration.`}
          </Notice>
          <div className="formactions">
            <LinkTo label="Open Broker connections" route="brokers" />
          </div>
        </>
      ) : loading && !retrying ? (
        <Empty>Loading…</Empty>
      ) : null}
      <Notice>
        {market
          ? 'Market runs read real quotes for the symbol on the wall clock. A proposal that needs you expires 60 seconds after it is made.' +
            (live ? ' Approved orders go to your live broker account.' : ' Orders go to the paper gateway.') +
            ' Each of the nine agents records its current model and profile revision with the run.'
          : live
            ? 'Recorded sessions use frozen market evidence and never send a live order; only Market runs can. Each of the nine agents records its current model and profile revision with the run.'
            : 'Runs use frozen market evidence and simulated model responses. Each of the nine agents records its current model and profile revision with the run.'}
      </Notice>
      <button type="submit" className="btn primary lg" disabled={pending || noSymbols || loading || !!refused}>
        Start the crew
      </button>
    </form>
  );
}
