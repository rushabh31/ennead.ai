/** Administration: live access (five steps, GO LIVE, revoke), health, reconciliation, setup. */
import { Failure } from '../failure';
import { uuid } from '../seed';
import { fmt, toCents } from '../money';
import { BLOCKED, type Handler, type World } from '../world';

const BROKERS = ['Alpaca', 'Robinhood MCP'] as const;
const LIMIT_MESSAGE = 'Planned loss must fit the gap and daily limits, and the gap limit must fit the allocation.';
const invalid = (field: string, message: string) => new Failure(422, 'VALIDATION', message, { violations: [{ field, message }] });

export function admin(w: World): Record<string, Handler> {
  const state = () => w.liveStateView();
  const reconcileReport = (accountId: string) => {
    const env = w.envOfAccount(accountId);
    const e = w.economics(env);
    return {
      account_id: accountId, balanced: true, cash_ledger: fmt(e.cash), cash_account: fmt(e.cash), unknown_submissions: 0, open_breaks: [],
      egress_enabled: w.accounts[env].egress_enabled, checked_at: w.now(),
    };
  };
  const guardOperator = () => {
    if (!w.operatorEnabled) throw new Failure(403, 'LIVE_DISABLED', BLOCKED.operator_disabled);
  };

  return {
    getHealth: () => ({ status: 'ok', ready: true, schema_version: 1 }),
    completeSetup: () => ({ ok: true }),
    logout: () => undefined,
    getHealthReport: () => ({
      schema_version: 1, migrations_applied: true, fixtures: [], mode: 'paper', gateway: { kind: 'simulator', capabilities_ok: true, writer_epoch: 1 },
      time_skew_ms: 0, feed: { kind: 'fixture', healthy: true }, stream_lag_ms: 0, model_routes: [], research_worker: { healthy: true },
      account_worker: { healthy: true }, egress: { live: w.operatorEnabled && w.liveReady() && w.accounts.live.egress_enabled ? 'enabled' : 'disabled', paper_broker: 'enabled' },
    }),
    reconcileAccount: (p) => reconcileReport(p.accountId!),
    setAccountEgress: (p, body) => {
      const env = w.envOfAccount(p.accountId!);
      w.accounts[env].egress_enabled = Boolean(body?.enable);
      return reconcileReport(p.accountId!);
    },
    listAccountBreaks: () => ({ items: [] }),
    setBreakDisposition: () => {
      throw new Failure(404, 'NOT_FOUND', 'Break not found.');
    },

    // live access (B2)
    getLiveAccess: () => state(),
    putLiveAccessBroker: (_, body) => {
      guardOperator();
      const broker = BROKERS.find((b) => b === body?.broker);
      const alias = String(body?.alias ?? '').trim();
      const ref = String(body?.ref ?? '').trim();
      if (!broker) throw invalid('broker', 'Choose Alpaca or Robinhood MCP.');
      if (!alias) throw invalid('alias', 'Enter an account alias.');
      if (!/^vault:.+/.test(ref)) throw invalid('ref', 'Use a vault reference such as vault:broker/main.');
      // 409 while the live account holds exposure and the broker or credential would change
      const exposed = w.runsOf('live').some((r) => ['Accepted', 'Partial fill', 'Open', 'Exiting'].includes(r.status));
      if (exposed && w.live.broker && (w.live.broker.broker !== broker || w.live.broker.ref !== ref))
        throw new Failure(409, 'CONFLICT', 'The live account holds positions or working orders: the broker connection cannot change now.');
      w.live.broker = { broker, alias, ref };
      // step 1 writes the live connection: an Alpaca choice is the live book's own Alpaca connection
      if (broker === 'Alpaca' && !w.bookConnection('live')) {
        const paper = w.bookConnection('paper');
        w.connections.push({ ...(paper ?? {}), connection_id: uuid(6100), name: 'Alpaca', broker: 'alpaca', environment: 'live', status_label: 'Draft configured', execution_label: 'Design preview', draft: null });
      }
      w.changed('Broker connection');
      return state();
    },
    putLiveAccessLimits: (_, body) => {
      guardOperator();
      let c: { capital: number; loss: number; stress: number; dayLoss: number };
      try {
        c = { capital: toCents(body.capital), loss: toCents(body.planned_loss), stress: toCents(body.stress_limit), dayLoss: toCents(body.daily_loss) };
      } catch {
        throw new Failure(422, 'VALIDATION', 'Amounts must be decimal strings with at most two decimals.');
      }
      if (c.capital <= 0 || c.loss <= 0 || c.stress <= 0 || c.dayLoss <= 0 || c.loss > c.stress || c.stress > c.capital || c.loss > c.dayLoss)
        throw new Failure(422, 'VALIDATION', LIMIT_MESSAGE, { violations: [{ field: 'planned_loss', message: LIMIT_MESSAGE }] });
      Object.assign(w.liveMandate(), c);
      w.liveMandate().revision++;
      w.live.limitsSaved = true;
      w.changed('Live limits');
      return state();
    },
    putLiveAccessAuthority: (_, body) => {
      guardOperator();
      if (body?.authority !== 'review' && body?.authority !== 'auto') throw invalid('authority', 'Choose review or auto.');
      if (!['session', '7d', '30d'].includes(body?.expiry)) throw invalid('expiry', 'Choose session, 7d or 30d.');
      w.live.authority = body.authority;
      w.live.expiryChoice = body.expiry;
      w.live.expiresAt = w.expiryFor(body.expiry);
      w.liveMandate().authority = body.authority === 'auto' ? 'auto_paper' : 'review';
      w.changed('Authority');
      return state();
    },
    unlockLiveAccess: (_, body) => {
      guardOperator();
      if (body?.confirm !== 'GO LIVE') throw invalid('confirm', 'Type GO LIVE to unlock.');
      // test-vectors/live-access.json#unlock: Robinhood live is 403, every other readiness refusal 409 with its message
      const refusal = w.liveCheck(true);
      if (refusal?.key === 'robinhood_live') throw new Failure(403, 'LIVE_DISABLED', refusal.message);
      if (refusal) throw new Failure(409, 'CONFLICT', refusal.message);
      w.live.unlocked = true;
      w.live.unlockedAt = w.now();
      w.live.revoked = false;
      w.live.revision++;
      // desk-api (crates/storage live_access.rs)
      w.log('Live', 'Live trading unlocked (GO LIVE)');
      return state();
    },
    revokeLiveAccess: (_p: Record<string, string>, body: any) => {
      w.live.unlocked = false;
      w.live.revoked = true;
      w.live.revokedAt = w.now();
      w.live.revision++;
      w.log('Live', `Live trading revoked: ${body?.reason ?? ''}`);
      // positions are not sold; exits and flatten keep routing while the operator flag is on
      return state();
    },
  };
}
