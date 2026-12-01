/** Test seam of the data layer: the Ennead mock engine behind the real client. */
import { afterEach } from 'vitest';
import { api, apiX, ApiError, resetClient } from '../../api/client';
import { createMock, installMock, type Mock } from '../../mocks';

let uninstall: (() => void) | undefined;
afterEach(() => {
  uninstall?.();
  uninstall = undefined;
});

export const ids = { paper: '00000000-0000-4000-8000-000000000002', live: '00000000-0000-4000-8000-000000000004' };

export function useEnnead(options: Parameters<typeof createMock>[0] = {}): Mock {
  uninstall?.();
  resetClient();
  const mock = createMock({ engine: 'ennead', ...options });
  uninstall = installMock(mock);
  return mock;
}

export const rejects = async (p: Promise<unknown>): Promise<ApiError> => {
  try {
    await p;
  } catch (e) {
    return e as ApiError;
  }
  throw new Error('expected a failure');
};

/** the seeded run of a book, found through the public API */
export async function firstRun(env: 'paper' | 'live') {
  const { items } = await api.listRuns({ accountId: ids[env] });
  return items[items.length - 1]!;
}

export const MONEY = /^-?\d+\.\d{2}$/;
export { api, apiX };

import type { RunSnapshot } from '../../api/types';
/** a snapshot whose Ennead projection fields are all present (the mock always sends them) */
export type RoomSnap = RunSnapshot &
  Required<Pick<RunSnapshot, 'crew' | 'lanes' | 'phases' | 'votes' | 'dissents' | 'pnl_by_bar' | 'spend_by_bar' | 'quote'>>;
export const snapshotOf = async (runId: string, environment?: 'paper' | 'live') =>
  (await apiX.getRunSnapshot(runId, environment)) as RoomSnap;
