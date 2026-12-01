/**
 * The broker connection a book trades Market runs on. Broker connections shows the workspace tiles in both books
 * (`connections`, the default request); the live book's own Alpaca connection comes from
 * `GET /v1/connections?environment=live` (`liveConnections`). The Market-run dialog and the market symbols editor
 * use the book's OWN Alpaca connection, never the other book's: the server refuses a symbol outside it.
 */
import { api, type Schemas } from '../api/client';
import { useLoad } from './hooks';
import { ON_OPEN, setRead, useSharedRead } from './reads';
import { useStore, type Mode } from './store';

export type Connection = Schemas['Connection'];

/** The book's own Alpaca connection in a list (paper: the paper connection; live: the one chosen in step 1). */
export function marketConnection(connections: Connection[] | undefined, mode: Mode): Connection | undefined {
  return (connections ?? []).find((c) => c.broker === 'alpaca' && c.environment === mode);
}

/** The Alpaca connection of the book on screen, read from that book's list. */
export function useMarketConnection(enabled = true): { connection?: Connection; loading: boolean; error?: string } {
  const store = useStore();
  const key = store.mode === 'live' ? 'liveConnections' : 'connections';
  useLoad(enabled ? [key] : []);
  const list = store[key];
  const error = store.errors?.[key];
  return { connection: marketConnection(list, store.mode), loading: list === undefined && !error, error };
}

/** The shared read of a connection's market universe (one per connection id, for the dialog and the symbols editor). */
export const universeKey = (connectionId: string): string => 'universe:' + connectionId;

export type Universe = Schemas['MarketUniverse'];

/**
 * A connection's market universe through the shared reads layer: the client-wide 429 cool-down, the retry after
 * Retry-After (with `retryIn` for the countdown) and the last good list kept on a failed re-read. A save puts its
 * answer into the same read (`saveUniverse`).
 */
export function useUniverse(connectionId: string | undefined, enabled = true) {
  // read when the dialog or editor opens (the universe can change on another screen or tab); readers that mount
  // together share one request
  return useSharedRead<Universe>(
    enabled && connectionId ? universeKey(connectionId) : undefined,
    () => api.getMarketUniverse({ connectionId: connectionId! }),
    ON_OPEN,
  );
}

/** Saves a connection's universe; the shared read takes the server's answer. */
export async function saveUniverse(connectionId: string, body: Parameters<typeof api.putMarketUniverse>[1]): Promise<Universe> {
  const saved = await api.putMarketUniverse({ connectionId }, body);
  setRead(universeKey(connectionId), saved);
  return saved;
}
