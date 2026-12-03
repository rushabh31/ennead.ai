/** Prototype `brokerForm` and the `brokerForm` submit. */
import { useRef, useState, type FormEvent } from 'react';
import { api, type Schemas } from '../../api/client';
import { closeDialog, openDialog } from '../../shell/dialog';
import { toast } from '../../shell/toast';
import { copy } from '../../copy';
import { saveUniverse, useMarketConnection, useUniverse } from '../../state/connections';
import { discoveryKey, setRead, useDiscovery } from '../../state/reads';
import { useStore } from '../../state/store';
import { Field, Input, LinkTo, Notice, Pill, Select } from '../../ui/primitives';
import { SAVED, toastError } from '../common';

type Connection = Schemas['Connection'];

/** `real`: a real workspace, where the simulator's seeded demo scenario is not described. */
export function openBroker(connection: Connection, real = false): void {
  if (connection.broker === 'simulator')
    openDialog(
      connection.name,
      <>
        <Pill cl="mint">Paper engine</Pill>
        {real ? null : (
          <p>
            Executes the seeded KITE scenario on the desk paper simulator. Partial fills, duplicate-fill suppression and
            trade economics come from a fixed replay.
          </p>
        )}
        <LinkTo label="View positions" route="orders" />
      </>,
    );
  else
    openDialog(
      connection.name + ' integration',
      <>
        <BrokerForm connection={connection} />
        {connection.broker === 'alpaca' ? <UniverseForm connection={connection} /> : null}
      </>,
    );
}

const ALPACA_ENDPOINTS: Record<string, string> = {
  Paper: 'https://paper-api.alpaca.markets',
  Live: 'https://api.alpaca.markets',
};

function BrokerForm({ connection }: { connection: Connection }) {
  const { refetch } = useStore();
  const [pending, setPending] = useState(false);
  const endpoint = useRef<HTMLInputElement>(null);
  const alpaca = connection.broker === 'alpaca';
  const draft = connection.draft;

  const submit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const body = Object.fromEntries(new FormData(e.currentTarget)) as unknown as Schemas['ConnectionDraft'];
    setPending(true);
    try {
      await api.saveConnectionDraft({ connectionId: connection.connection_id }, body);
      closeDialog();
      toast(SAVED);
      await refetch(['connections', 'activity']);
    } catch (error) {
      toastError(error);
      setPending(false);
    }
  };

  return (
    <form id="brokerForm" data-name={connection.name} onSubmit={submit}>
      <Notice>
        Save a setup draft. Broker credentials are read by the account worker only. Live routing stays locked until live
        access is unlocked.
      </Notice>
      <Field label="Environment">
        <Select
          name="environment"
          options={alpaca ? ['Paper', 'Live'] : ['Live']}
          value={draft?.environment}
          onChange={(e) => {
            if (alpaca) endpoint.current!.value = ALPACA_ENDPOINTS[e.target.value]!;
          }}
        />
      </Field>
      <Field label="Account alias">
        <Input name="alias" value={draft?.alias || ''} required placeholder="Trading account" />
      </Field>
      <Field label={alpaca ? 'Broker credential reference' : 'MCP authorization reference'}>
        <Input name="ref" value={draft?.ref || 'vault:broker/'} required pattern="vault:.+" />
      </Field>
      <Field label="Gateway endpoint">
        <input
          name="endpoint"
          type="url"
          required
          ref={endpoint}
          defaultValue={
            draft?.endpoint || (alpaca ? ALPACA_ENDPOINTS.Paper : 'https://agent.robinhood.com/mcp/trading')
          }
        />
      </Field>
      <button type="submit" className="btn primary" disabled={pending}>
        Save integration draft
      </button>
    </form>
  );
}

/** "aapl, msft  KITE" as ["AAPL", "KITE", "MSFT"]: split on commas and spaces, upper-case, de-duplicate, sort. */
export const parseSymbols = (text: string): string[] =>
  [...new Set(text.split(/[\s,]+/).map((x) => x.trim().toUpperCase()).filter(Boolean))].sort();

/**
 * The market symbols of the book on screen. The tile is the workspace's Alpaca tile in both books; in the live book
 * the symbols are the LIVE account's own Alpaca connection's (GET /v1/connections?environment=live), never the paper
 * one's, because a live Market run trades only its own universe.
 */
export function UniverseForm({ connection }: { connection: Connection }) {
  const { mode } = useStore();
  const live = mode === 'live';
  const own = useMarketConnection(live);
  if (!live) return <UniverseEditor connection={connection} />;
  if (own.connection) return <UniverseEditor key={own.connection.connection_id} connection={own.connection} />;
  return (
    <Notice>
      {own.loading
        ? 'Loading…'
        : (own.error ?? 'The live book has no Alpaca connection yet. Choose it in Live access, step 1, then add its market symbols.')}
    </Notice>
  );
}

/**
 * The market universe of an Alpaca connection: the venue symbols Market runs may trade (GET/PUT
 * /v1/connections/{id}/market-universe). Not in the reference: it reuses the dialog's form classes.
 */
function UniverseEditor({ connection }: { connection: Connection }) {
  const { refetch, summary } = useStore();
  const id = connection.connection_id;
  // real desk row 15: on a real workspace the owner's symbols are pins next to the crew's discovery rules
  const real = summary?.workspace_kind === 'real';
  const discovery = useDiscovery(real ? id : undefined);
  const policy = discovery.data?.policy;
  const [findOn, setFindOn] = useState<boolean>();
  const enabled = findOn ?? policy?.enabled ?? false;
  const excludesInput = useRef<HTMLInputElement>(null);
  // the shared read of this connection's universe (state/connections.ts): the same read as the Market-run dialog's, with
  // the client's 429 cool-down and a retry after Retry-After; a save puts its answer into it
  const read = useUniverse(id);
  const [saveError, setSaveError] = useState<string>();
  const [chosenFeed, setFeed] = useState<'iex' | 'sip'>();
  const [pending, setPending] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const symbols = read.data?.symbols;
  // "Always include" edits the owner's own rows only: the crew's discovery rows are never saved back as owner pins
  // (on live that would re-lock live access).
  const pins = read.data?.pinned;
  // live terms: any edit here re-locks an unlocked live account when saved
  const [edited, setEdited] = useState(false);
  const relocks = connection.environment === 'live' && (edited || findOn !== undefined);
  const feed = chosenFeed ?? read.data?.feed ?? 'iex';
  const retrying = symbols === undefined && !!read.error && !!read.transient;
  const readRefused = symbols === undefined && !!read.error && !read.transient ? read.error : undefined;
  const error = saveError ?? readRefused;

  const submit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const next = parseSymbols(input.current?.value ?? '');
    setPending(true);
    setSaveError(undefined);
    try {
      // on a real workspace each PUT is sent only when its part changed (on live either one re-locks live access)
      const universeChanged = !real || next.join(',') !== (pins ?? []).join(',') || feed !== (read.data?.feed ?? 'iex');
      if (universeChanged) {
        const saved = await saveUniverse(id, { symbols: next, feed });
        setFeed(saved.feed ?? feed);
        if (input.current) input.current.value = saved.pinned.join(', ');
      }
      if (real && policy) {
        const excludes = parseSymbols(excludesInput.current?.value ?? '');
        if (enabled !== policy.enabled || excludes.join(',') !== [...policy.excludes].sort().join(',')) {
          // PUT replaces the policy: send the one read with only the two fields this form edits changed
          setRead(discoveryKey(id), await api.putDiscovery({ connectionId: id }, { ...policy, enabled, excludes }));
          setFindOn(undefined);
        }
      }
      setEdited(false);
      toast('Market symbols saved');
      void refetch(['activity']);
    } catch (err) {
      setSaveError(err instanceof Error ? err.message : String(err));
    } finally {
      setPending(false);
    }
  };

  return (
    <form id="universeForm" aria-label="Market symbols" onSubmit={submit} onInput={() => setEdited(true)} style={{ marginTop: 18 }}>
      <div className="eyebrow">Market symbols</div>
      <p className="muted" style={{ margin: '4px 0 10px', fontSize: 13 }}>
        The symbols Market runs may trade with real quotes from this connection.
      </p>
      {retrying ? (
        <Notice>{read.limited ? copy.common.readLimited(read.retryIn ?? 1) : `${read.error} Retrying in ${read.retryIn ?? 1} s.`}</Notice>
      ) : symbols === undefined && !error ? (
        <Notice>Loading…</Notice>
      ) : (
        <Field label={real ? copy.deskStatus.pinsLabel : 'Symbols'} help="Comma-separated venue symbols, for example AAPL, MSFT.">
          <input
            key={pins?.join(',') ?? 'none'}
            ref={input}
            name="symbols"
            type="text"
            autoComplete="off"
            spellCheck={false}
            defaultValue={(pins ?? []).join(', ')}
          />
        </Field>
      )}
      {real && policy ? (
        <>
          <Field label={copy.deskStatus.excludesLabel} help="Comma-separated venue symbols, for example AAPL, MSFT.">
            <input
              key={policy.excludes.join(',')}
              ref={excludesInput}
              name="excludes"
              type="text"
              autoComplete="off"
              spellCheck={false}
              defaultValue={policy.excludes.join(', ')}
            />
          </Field>
          <Field label={copy.deskStatus.discoverySwitch}>
            <button type="button" className="switch" role="switch" aria-checked={enabled} onClick={() => setFindOn(!enabled)} />
          </Field>
        </>
      ) : real && discovery.error ? (
        <Notice cls="bad">{discovery.error}</Notice>
      ) : null}
      {symbols !== undefined || error ? (
        <Field
          label="Data feed"
          help={feed === 'iex' ? 'IEX quotes come from one exchange and are indicative: an entry needs a fresh one.' : 'SIP is the national best bid and offer (needs the subscription).'}
        >
          <select name="feed" value={feed} onChange={(e) => setFeed(e.target.value as 'iex' | 'sip')}>
            <option value="iex">IEX (indicative)</option>
            <option value="sip">SIP</option>
          </select>
        </Field>
      ) : null}
      {relocks ? <Notice>{copy.deskStatus.relockWarning}</Notice> : null}
      {error ? <Notice cls="bad">{error}</Notice> : null}
      <button type="submit" className="btn" disabled={pending || (symbols === undefined && !error) || (real && !policy)}>
        Save symbols
      </button>
    </form>
  );
}
