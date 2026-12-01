/** Shell data: who is signed in, workspace preferences (theme, watchlist), the activity log. */
import { Failure } from '../failure';
import { ACCOUNT_ID, TENANT_ID, type Handler, type World } from '../world';
import { uuid } from '../seed';

const SCOPES = [
  'mandate:write', 'mandate:activate', 'research:run', 'research:read', 'trace:read', 'trade:approve', 'risk:pause', 'risk:cancel',
  'risk:flatten', 'performance:read', 'models:write', 'models:test', 'strategy:evaluate', 'connection:read', 'connection:write',
  'workspace:write', 'admin:operate', 'live:unlock',
];

export function shell(w: World): Record<string, Handler> {
  return {
    getMe: () => ({
      user: { user_id: uuid(3), display_name: 'Rushabh', initials: 'RP', role: 'owner' },
      tenant_id: TENANT_ID,
      workspace_name: w.preferences.workspace_name,
      scopes: SCOPES,
      accounts: [
        { account_id: ACCOUNT_ID.paper, environment: 'paper', display_name: 'Paper account', enabled: true, readable: true, disabled_reason: null },
        {
          account_id: ACCOUNT_ID.live, environment: 'live', display_name: 'Live account', enabled: w.liveReady(), readable: true,
          disabled_reason: w.liveReady() ? null : (w.liveStateView().blocked_reason ?? 'Live trading is locked.'),
        },
      ],
    }),
    getPreferences: () => w.preferences,
    putPreferences: (_, body) => {
      const name = String(body?.workspace_name ?? '').trim();
      if (!name) throw new Failure(422, 'VALIDATION', 'Enter a workspace name.', { violations: [{ field: 'workspace_name', message: 'Enter a workspace name.' }] });
      if (body.theme !== 'light' && body.theme !== 'dark')
        throw new Failure(422, 'VALIDATION', 'Theme must be light or dark.', { violations: [{ field: 'theme', message: 'Theme must be light or dark.' }] });
      const before = w.preferences;
      w.preferences = { ...body, workspace_name: name, watchlist: [...(body.watchlist ?? [])] };
      const general = ['workspace_name', 'timezone', 'density', 'show_exposure_alerts'] as const;
      if (general.some((k) => before[k] !== w.preferences[k])) w.log('Workspace', 'Workspace preferences updated');
      return w.preferences;
    },
    listActivity: (p) => {
      const limit = Math.min(Number(p.limit ?? 200) || 200, 500);
      return { items: w.activity.slice(0, limit), next_cursor: null, total: w.activity.length };
    },
    exportActivity: () => w.activity,
  };
}
