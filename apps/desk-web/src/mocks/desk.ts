/**
 * Registry of the mock server's engines. `ennead` (default for the dev server) serves both books, live access,
 * guards and routing through the handlers in `./handlers/*` (one file per area); `legacy` is the Vector-era
 * single-account mock that the not-yet-ported screens and their tests still use.
 */
import type { OperationId } from '../api/client';
import { Failure } from './failure';
import { buildHandlers } from './handlers';
import { createLegacyDesk } from './legacy';
import { clone } from './seed';
import { createWorld } from './world';

export { Failure };
export type EngineName = 'ennead' | 'legacy';
export interface DeskOptions {
  autoPace?: boolean;
  engine?: EngineName;
  /** DESK_LIVE_TRADING of the simulated server (default true: the mock simulates the venue) */
  operatorEnabled?: boolean;
  /** refuse live entries from fixture-derived runs with the contract message (default off: the mock simulates the venue) */
  realGate?: boolean;
  /** sessionStorage key: the world survives a page reload */
  persist?: string;
  /** the preferences' starting theme */
  theme?: 'light' | 'dark';
  /** the session fixture of the seeded runs (default `earnings-session-t2`, A §7) */
  fixture?: 'earnings-session' | 'earnings-session-t2';
  /** a world in which Target 2 fills (closes 51.14, 51.18, 51.05 from bar 21) */
  targetFills?: boolean;
}
type AnyOperation = OperationId;

function createEnneadDesk(options: DeskOptions) {
  const world = createWorld(options);
  const handlers = buildHandlers(world);
  const seedRun = world.runsOf('paper').find((r) => r.id === 'R-1042')!;
  const approveSeed = () => {
    world.approve(seedRun);
    world.advance(seedRun, 11);
    return { replayed: false };
  };
  return {
    world,
    seedRunId: seedRun.uuid as string,
    EventSource: world.hub.EventSource,
    /** moves a run's simulated clock to `to` (it holds where an approval is awaited) */
    advance: (to: number, runId = seedRun.uuid) => world.advance(world.find(runId), to),
    approveSeed,
    finishRun(status: 'Closed' | 'Declined') {
      if (status === 'Declined') return void world.decline(seedRun);
      approveSeed();
      world.advance(seedRun, 23);
    },
    handles: (op: AnyOperation) => op in handlers,
    handle(op: AnyOperation, params: Record<string, string>, body: unknown, headers: Record<string, string>) {
      const h = handlers[op];
      if (!h) throw new Failure(404, 'NOT_FOUND', 'No mock handler for ' + op);
      const result = h(params, body, headers);
      world.save();
      return result === undefined ? undefined : clone(result);
    },
    dispose: () => world.dispose(),
  };
}

/** What `createMock` needs from an engine. */
export interface Engine {
  /** the Ennead engine's state (tests inspect and drive it); absent in the legacy engine */
  world?: ReturnType<typeof createWorld>;
  seedRunId: string;
  EventSource: unknown;
  advance: (to: number, runId?: string) => void;
  approveSeed: () => unknown;
  finishRun: (status: 'Closed' | 'Declined') => void;
  handles: (op: AnyOperation) => boolean;
  handle: (op: AnyOperation, params: Record<string, string>, body: unknown, headers: Record<string, string>) => unknown;
  dispose: () => void;
}

export function createDesk(options: DeskOptions = {}): Engine {
  const engine: EngineName = options.engine ?? (options.autoPace ? 'ennead' : 'legacy');
  return (engine === 'ennead' ? createEnneadDesk(options) : createLegacyDesk(options)) as unknown as Engine;
}
