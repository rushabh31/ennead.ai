/** Agents and research: strategies, evaluations, providers, model profiles and routing, broker connections. */
import { Failure } from '../failure';
import { MODEL_META, PRESETS, PROVIDER_CATALOG, ROLE_KEYS } from '../fixture';
import { fmt, toCents } from '../money';
import { digest, uuid } from '../seed';
import type { Handler, World } from '../world';

const REASONING: Record<string, { kind: string; label: string; values: string[] }> = {
  effort: { kind: 'effort', label: 'Reasoning effort', values: ['default', 'low', 'medium', 'high'] },
  adaptive: { kind: 'adaptive', label: 'Adaptive thinking effort', values: ['default', 'low', 'medium', 'high'] },
  tokens: { kind: 'tokens', label: 'Thinking budget · tokens', values: [] },
  toggle: { kind: 'toggle', label: 'Thinking mode', values: ['default', 'enabled', 'disabled'] },
  none: { kind: 'none', label: 'Reasoning control', values: ['default'] },
};

const env = (p: Record<string, string>): 'paper' | 'live' => (p.environment === 'live' ? 'live' : 'paper');

/** the daily ceiling must cover one call (decimal strings compared as cents) */
function coversOneCall(cfg: any): boolean {
  try {
    return toCents(cfg.day) >= toCents(cfg.cap);
  } catch {
    return false;
  }
}

export function agents(w: World): Record<string, Handler> {
  const profile = (id: string) => {
    const p = w.profiles.find((x) => x.profile_id === id);
    if (!p) throw new Failure(404, 'NOT_FOUND', 'Profile not found.');
    return p;
  };
  const provider = (id: string) => {
    const p = w.providerById(id);
    if (!p) throw new Failure(404, 'NOT_FOUND', 'Provider not found.');
    return p;
  };
  /** the contract's model list: split a comma-separated string, trim, drop empties, de-duplicate */
  const modelList = (v: unknown): string[] =>
    [...new Set((Array.isArray(v) ? v : String(v ?? '').split(',')).map((m) => String(m).trim()).filter(Boolean))];
  const providerFrom = (body: any, id: string) => {
    const method: string = body.credential ?? body.method ?? 'fixture';
    return {
      id, name: body.name, type: body.type, endpoint: body.endpoint, models: modelList(body.models), credential: method,
      credential_label: method === 'fixture' ? 'Built-in fixture' : method === 'none' ? 'None' : method === 'session' ? 'Session key loaded' : 'Vault reference',
      verified: false, assigned_roles: w.profiles.filter((p) => p.published.provider === id).length,
    };
  };
  /** this workspace's latest approval event per strategy version (contract StrategyApprovalEvent) */
  const approvals = new Map<string, { action: 'approve' | 'withdraw'; manifest_digest: string; actor_user_id: string; actor_name: string | null; note: string | null; occurred_at: string }>();
  const version = (id: string) => {
    const v = w.strategies.find((x) => x.strategy_version_id === id);
    if (!v) throw new Failure(404, 'NOT_FOUND', 'Strategy version not found.');
    return v;
  };
  /** contract StrategyApproval; manifests ship unreviewed, so a version is live-eligible only through a current approval */
  const approvalView = (v: any) => {
    const ev = approvals.get(v.strategy_version_id);
    const event = ev ? { ...ev, current: ev.manifest_digest === v.content_digest } : null;
    const manifestApproved = v.status === 'approved' && !!v.reviewer && v.reviewer !== 'unreviewed';
    return {
      strategy_version_id: v.strategy_version_id, name: v.name, version: v.version, semver: v.version + '.0.0', status: v.status,
      reviewer: v.reviewer ?? 'unreviewed', content_digest: v.content_digest, run_sources: ['fixture', 'market'], manifest_approved: manifestApproved,
      approval: event,
      live_eligible: v.status !== 'quarantined' && (manifestApproved || (event?.action === 'approve' && event.current)),
    };
  };
  const connection = (id: string) => {
    const c = w.connections.find((x) => x.connection_id === id);
    if (!c) throw new Failure(404, 'NOT_FOUND', 'Connection not found.');
    return c;
  };
  /** the checks a draft must pass before it can be published */
  function checksFor(cfg: any) {
    const p = w.providerById(cfg.provider);
    const ok = {
      schema: !!cfg.prompt?.trim() && Array.isArray(cfg.tools) && cfg.tools.length > 0,
      route: !!p && p.verified && p.models.includes(cfg.model) && (!cfg.fallback || !!w.providerById(cfg.fallback)?.verified),
      tools: Array.isArray(cfg.tools) && cfg.tools.length > 0,
      budget: coversOneCall(cfg),
    };
    return Object.entries(ok).map(([name, passed]) => ({ name, ok: passed }));
  }
  const failedMessage = (cfg: any) => {
    const p = w.providerById(cfg.provider);
    if (!p || !p.verified || !p.models.includes(cfg.model)) return 'Check the provider connection first.';
    return 'Add instructions and a tool. The daily budget must cover one call.';
  };

  return {
    // strategies and evaluations
    listStrategyVersions: () => ({ items: w.strategies }),
    listStrategyApprovals: () => ({ items: w.strategies.map(approvalView) }),
    approveStrategyVersion: (p, body) => {
      const v = version(p.strategyVersionId!);
      const id = v.strategy_version_id;
      if (body?.confirm !== 'APPROVE ' + id)
        throw new Failure(422, 'VALIDATION', `Type APPROVE ${id} exactly to approve this version.`, { violations: [{ field: 'confirm', message: 'mismatch' }] });
      if (v.status === 'quarantined') throw new Failure(409, 'CONFLICT', 'A quarantined version cannot be approved.');
      if (body.content_digest && body.content_digest !== v.content_digest)
        throw new Failure(409, 'CONFLICT', 'The manifest changed since you reviewed it. Review the current version.');
      approvals.set(id, { action: 'approve', manifest_digest: v.content_digest, actor_user_id: uuid(3), actor_name: w.base.getMe?.user?.display_name ?? 'You', note: body.note ?? null, occurred_at: w.now() });
      w.log('Research', `${id} · Approved for live entries`);
      return approvalView(v);
    },
    withdrawStrategyVersion: (p, body) => {
      const v = version(p.strategyVersionId!);
      const id = v.strategy_version_id;
      if (typeof body?.reason !== 'string' || !body.reason.trim()) throw new Failure(422, 'VALIDATION', 'A reason is required.');
      if (approvals.get(id)?.action !== 'approve') throw new Failure(409, 'CONFLICT', 'This version has no approval to withdraw.');
      approvals.set(id, { action: 'withdraw', manifest_digest: v.content_digest, actor_user_id: uuid(3), actor_name: w.base.getMe?.user?.display_name ?? 'You', note: body.reason, occurred_at: w.now() });
      w.log('Research', `${id} · Live approval withdrawn`);
      return approvalView(v);
    },
    getStrategyVersion: (p) => {
      const v = w.strategies.find((x) => x.strategy_version_id === p.strategyVersionId);
      if (!v) throw new Failure(404, 'NOT_FOUND', 'Strategy version not found.');
      return v;
    },
    startEvaluation: (p, body) => {
      const wide = body.dataset === 'Wide-spread session';
      const rows = wide
        ? [['baseline', 'Baseline', '0.00', '0.00'], ['news_analyst', 'News analyst', '-0.16', '0.16'], ['full_team', 'Full team', '-0.84', '0.84']]
        : [['baseline', 'Baseline', '27.24', '0.00'], ['news_analyst', 'News analyst', '27.08', '0.16'], ['full_team', 'Full team', '26.40', '0.84']];
      const e = {
        evaluation_id: uuid(w.ids()), dataset: body.dataset, capital: body.capital, status: 'complete',
        created_at: w.now(),
        variants: rows.map(([variant, label, net, cost]) => ({ variant, label, net_result: net, trade_count: wide ? 0 : 1, model_cost: cost })),
      };
      w.evaluations.unshift(e);
      w.log('Research', 'Completed fixture comparison · ' + body.dataset);
      return e;
    },
    listEvaluations: () => ({ items: w.evaluations }),
    getEvaluation: (p) => {
      const e = w.evaluations.find((x) => x.evaluation_id === p.evaluationId);
      if (!e) throw new Failure(404, 'NOT_FOUND', 'Evaluation not found.');
      return e;
    },

    // providers
    listProviders: () => {
      w.refreshAssigned();
      return { items: w.providers };
    },
    createProvider: (_, body) => {
      const p = providerFrom(body, uuid(w.ids()));
      w.providers.push(p);
      w.log('Provider', p.name + ' · Connection saved');
      return p;
    },
    updateProvider: (p, body) => {
      const old = provider(p.providerId!);
      const next = providerFrom(body, old.id);
      if (w.profiles.some((x) => x.published.provider === old.id && !next.models.includes(x.published.model)))
        throw new Failure(422, 'VALIDATION', 'Keep models that published agent profiles use.');
      Object.assign(old, next);
      w.log('Provider', next.name + ' · Connection saved');
      return old;
    },
    probeProvider: (p) => {
      const found = provider(p.providerId!);
      found.verified = true;
      w.log('Provider', found.name + ' · Passed offline configuration check');
      return found;
    },
    disableProvider: (p, body) => Object.assign(provider(p.providerId!), { disabled_at: w.now(), disabled_reason: body?.reason ?? null }),
    enableProvider: (p) => Object.assign(provider(p.providerId!), { disabled_at: null, disabled_reason: null }),
    getModelCapabilities: (p) => {
      const type = provider(p.providerId!).type as string;
      const r = REASONING[PROVIDER_CATALOG[type]?.reasoning ?? 'none']!;
      return {
        ...(w.base.getModelCapabilities.example_openai as object), provider_type: type.toLowerCase(), model: p.model,
        reasoning: {
          kind: r.kind, label: r.label, allowed_values: r.values, range: r.kind === 'tokens' ? { min: 0, max: 32768 } : null,
          help: r.kind === 'none' ? 'No additional control in this fixture.' : null,
        },
      };
    },
    getModelCheck: () => {
      throw new Failure(404, 'NOT_FOUND', 'Model check not found.');
    },

    // profiles
    listModelProfiles: () => ({ items: w.profiles }),
    saveProfileDraft: (p, body) => {
      const found = profile(p.profileId!);
      found.draft_tested = false;
      // a draft identical to the published profile is no draft (the server drops it)
      const same = Object.keys(body).every((k) => JSON.stringify(body[k]) === JSON.stringify((found.published as any)[k]));
      found.draft = same ? null : { ...body, rev: found.published.rev, digest: digest(w.ids()) };
      w.log('Harness', found.name + (same ? ' · Draft cleared' : ' · Saved draft'));
      return found;
    },
    // market data of a connection: the symbol universe the desk watches, and the feeds' health (simple fixtures)
    // every mock symbol is the owner's own, so `pinned` equals `symbols` (the crew's rows exist only on a real desk)
    getMarketUniverse: (p) => ({ connection_id: connection(p.connectionId!).connection_id, symbols: [...w.universeOf(p.connectionId!)], pinned: [...w.universeOf(p.connectionId!)], feed: w.feedOf(p.connectionId!) }),
    putMarketUniverse: (p, body) => {
      const c = connection(p.connectionId!);
      if (!Array.isArray(body?.symbols)) throw new Failure(422, 'VALIDATION', 'symbols must be a list.', { violations: [{ field: 'symbols', message: 'required' }] });
      const symbols = [...new Set((body.symbols as string[]).map((x) => String(x).trim().toUpperCase()).filter(Boolean))].sort();
      const age = body.max_quote_age_ms;
      if (age !== undefined && age !== null && (!Number.isInteger(age) || age < 1000 || age > 60000))
        throw new Failure(422, 'VALIDATION', 'max_quote_age_ms must be between 1000 and 60000.', { violations: [{ field: 'max_quote_age_ms', message: 'out of range' }] });
      const bad = symbols.find((x) => !/^[A-Z][A-Z0-9.]{0,9}$/.test(x));
      if (bad) throw new Failure(422, 'VALIDATION', `${bad} is not a venue symbol.`, { violations: [{ field: 'symbols', message: 'invalid symbol' }] });
      if (body.feed !== undefined && body.feed !== 'iex' && body.feed !== 'sip')
        throw new Failure(422, 'VALIDATION', 'feed must be iex or sip.', { violations: [{ field: 'feed', message: 'invalid' }] });
      const before = JSON.stringify([w.universeOf(c.connection_id), w.feedOf(c.connection_id)]);
      w.universes[c.connection_id] = symbols;
      if (body.feed) w.feeds[c.connection_id] = body.feed;
      // desk-api (crates/storage market_data.rs): a Broker row, only when the universe changed
      if (before !== JSON.stringify([w.universeOf(c.connection_id), w.feedOf(c.connection_id)])) w.log('Broker', `${c.name} · Market universe saved: ${symbols.length} symbol${symbols.length === 1 ? '' : 's'}, feed ${w.feedOf(c.connection_id)}`);
      return { connection_id: c.connection_id, symbols, pinned: symbols, feed: w.feedOf(c.connection_id) };
    },
    getMarketFeed: (p) => {
      connection(p.connectionId!);
      return ['bars', 'quotes', 'news'].map((feed) => ({
        feed, last_attempt_at: '2026-11-20T15:10:00Z', last_success_at: '2026-11-20T15:10:00Z', last_error: null, consecutive_failures: 0,
      }));
    },
    discardProfileDraft: (p) => {
      const found = profile(p.profileId!);
      found.draft = null;
      found.draft_tested = false;
      return found;
    },
    testProfileDraft: (p, body) => {
      const found = profile(p.profileId!);
      const { test_spend_limit: _limit, ...input } = body;
      found.draft = { ...input, rev: found.published.rev, digest: digest(w.ids()) };
      const checks = checksFor(found.draft);
      const passed = checks.every((c) => c.ok);
      found.draft_tested = passed;
      w.log('Harness', found.name + (passed ? ' · Fixture validation passed' : ' · Fixture validation failed'));
      return { passed, draft_digest: found.draft.digest, checks, projected_max_cost: input.cap ?? '0.08', probe_cost: '0.00' };
    },
    publishProfile: (p, body) => {
      const found = profile(p.profileId!);
      if (!found.draft || !found.draft_tested || found.draft.digest !== body?.draft_digest)
        throw new Failure(422, 'VALIDATION', 'Test this draft with a verified provider before publishing.');
      found.published = { ...found.draft, rev: found.published.rev + 1 };
      found.draft = null;
      found.draft_tested = false;
      w.refreshAssigned();
      w.log('Harness', `${found.name} · Published profile v${found.published.rev}`);
      return found;
    },
    revokeModelProfile: (p) => {
      const found = profile(p.profileId!);
      found.published = { ...found.published, status: 'revoked' };
      return found;
    },

    // model routing (B4)
    listModelCatalog: () => ({
      items: w.providers.flatMap((pr) =>
        pr.models.map((model: string) => {
          const [tier, depth, speed, cost] = w.metaOf(model);
          return {
            provider_type: String(pr.type).toLowerCase(), model, tier, depth, speed,
            // the reference's pips: max(1, round(cost / 3 cents)), capped at 5
            cost_level: Math.min(5, Math.max(1, Math.floor((2 * cost + 3) / 6))), cost_per_call: MODEL_META[model] ? fmt(cost) : null, illustrative: true,
          };
        }),
      ),
    }),
    getModelRoutingSummary: (p) => w.routingSummary(env(p)),
    listModelRoutingPresets: () => ({
      items: PRESETS.map((pr) => ({
        key: pr.key, label: pr.label, description: pr.description, illustrative: true,
        assignments: pr.picks.map(([pi, mi], i) => {
          const pv = w.providers[pi]!;
          return { role: ROLE_KEYS[i], provider_type: String(pv.type).toLowerCase(), provider_id: pv.id, model: pv.models[mi] ?? pv.models[0] };
        }),
      })),
    }),
    stageModelRoutingPreset: (p) => {
      const preset = PRESETS.find((x) => x.key === p.presetKey);
      if (!preset) throw new Failure(404, 'NOT_FOUND', 'Preset not found.');
      const staged: { role: string; provider_id: string; model: string }[] = [];
      const unchanged: string[] = [];
      preset.picks.forEach(([pi, mi], i) => {
        const pv = w.providers[pi]!;
        const profile = w.profiles[i]!;
        const cfg = { ...w.staged(profile), provider: pv.id, model: pv.models[mi] ?? pv.models[0], reason: 'default' };
        if (cfg.fallback === pv.id) cfg.fallback = '';
        w.stage(profile, cfg);
        if (profile.draft) staged.push({ role: profile.role, provider_id: pv.id, model: cfg.model });
        else unchanged.push(profile.role);
      });
      w.log('Harness', 'Staged routing preset ' + preset.label);
      return { preset: preset.key, environment: env(p), staged, unchanged, skipped: [] };
    },
    discardModelRouting: (p) => {
      const discarded = w.profiles.filter((x) => x.draft).map((x) => x.role);
      w.profiles.forEach((x) => {
        x.draft = null;
        x.draft_tested = false;
      });
      return { environment: env(p), discarded };
    },
    /** All or none: every staged draft is checked first; any failure publishes nothing. */
    publishModelRouting: (p) => {
      const stagedProfiles = w.profiles.filter((x) => x.draft);
      const failed = stagedProfiles
        .filter((x) => !checksFor(x.draft).every((c) => c.ok))
        .map((x) => ({ role: x.role, message: `${x.name}: ${failedMessage(x.draft)}` }));
      if (failed.length) return { environment: env(p), published: [], failed };
      const published = stagedProfiles.map((x) => {
        x.published = { ...x.draft, rev: x.published.rev + 1 };
        x.draft = null;
        x.draft_tested = false;
        w.log('Harness', `${x.name} · Now runs on ${x.published.model} (v${x.published.rev})`);
        return { role: x.role, rev: x.published.rev, model: x.published.model };
      });
      w.refreshAssigned();
      return { environment: env(p), published, failed: [] };
    },

    // connections
    // desk-api: `environment=paper|live` (BookEnvironment, default paper). The paper book lists its tiles (the simulator,
    // paper Alpaca and the Robinhood MCP preview) and never the live Alpaca connection; the live book lists only the live
    // account's own: live Alpaca once live-access step 1 chose it, and the Robinhood MCP preview
    listConnections: (p) => {
      const liveAlpaca = (c: any) => c.broker === 'alpaca' && c.environment === 'live';
      const items =
        (p.environment ?? 'paper') === 'live'
          ? [...w.connections.filter(liveAlpaca), ...w.connections.filter((c) => c.broker === 'robinhood_mcp')]
          : w.connections.filter((c) => !liveAlpaca(c));
      return { items };
    },
    saveConnectionDraft: (p, body) => {
      const c = connection(p.connectionId!);
      // a live connection is written only by live access step 1
      if (c.environment === 'live' && c.broker === 'alpaca') throw new Failure(403, 'FORBIDDEN', 'The live connection is set up in Live access, step 1.');
      Object.assign(c, { draft: body, status_label: 'Draft configured' });
      w.log('Broker', c.name + ' · Setup draft saved');
      return c;
    },
    getConnectionCapabilities: (p) => {
      const c = connection(p.connectionId!);
      const live = c.environment === 'live';
      return {
        broker: c.broker, environment: c.environment, support_status: live ? 'proposed' : 'paper_tested', sides: ['buy', 'sell'], fractional_increment: null,
        time_in_force: ['day'], order_types: ['market', 'limit', 'stop'], preview: false, replace: false, native_stop: true, brackets_oco: false,
        reduce_only: true, idempotent_client_order_id: true, fill_stream: true, history_lookback_days: 30, rate_limit_per_minute: 200,
        polling_cadence_ms: null, expected_reconciliation_delay_ms: 0, credential_expires_at: null, tested_at: null, degraded_flags: [],
      };
    },
    testConnection: (p) => {
      connection(p.connectionId!);
      return { ok: true, tested_at: w.now(), checks: [{ name: 'configuration', ok: true }] };
    },
    activateConnection: (p) => {
      const c = connection(p.connectionId!);
      // live routing only ever comes from the live-access unlock
      if (c.environment === 'live') throw new Failure(403, 'LIVE_DISABLED', 'Live routing is enabled only by unlocking live access.');
      w.log('Broker', c.name + ' · New orders route here');
      return {
        account_id: w.base.getAccountSummary.account_id, connection_id: c.connection_id, environment: 'paper',
        gateway: c.broker === 'alpaca' ? 'alpaca_paper' : 'simulator', changed: true,
      };
    },
  };
}
