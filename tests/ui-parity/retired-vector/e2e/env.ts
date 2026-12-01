import { dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
export const ROOT = resolve(here, '../../..');
export const RESULTS = resolve(ROOT, 'tests/ui-parity/results');
export const BASELINES = resolve(ROOT, 'tests/ui-parity/baselines');
export const EXTERNAL = process.env.DESK_E2E_BASE_URL;
export const APP_URL = EXTERNAL ?? `http://127.0.0.1:${process.env.DESK_E2E_PORT ?? '18473'}`;
export const AUTH_STATE = resolve(RESULTS, 'auth.json');
export const SETUP_TOKEN_FILE =
  process.env.DESK_E2E_SETUP_TOKEN_FILE ??
  resolve(ROOT, EXTERNAL ? 'deploy/secrets/setup_token' : 'tests/ui-parity/results/stack/setup_token');
export const DATABASE_FILE = resolve(RESULTS, 'stack/database');
export const PROTOTYPE_URL = pathToFileURL(resolve(ROOT, 'docs/requirements/Vector-Trading-Desk.html')).href;
