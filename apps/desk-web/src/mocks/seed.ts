/** Seed data of the mock: `contracts/examples/fresh-install.json` with its placeholders filled in. */
import fresh from '../../../../contracts/examples/fresh-install.json';
import session from '../../../../contracts/test-vectors/earnings-session.json';

export { session };

export const uuid = (n: number) => '00000000-0000-4000-8000-' + String(n).padStart(12, '0');
export const digest = (n: number) => 'sha256:' + n.toString(16).padStart(64, '0');
export const NOW = '2026-11-20T15:10:00Z';

export const clone = <T>(v: T): T => JSON.parse(JSON.stringify(v)) as T;

export const bars = (session.bars.rows as (string | number)[][]).map(([bar, open, high, low, close]) => ({
  bar: bar as number,
  open: String(open),
  high: String(high),
  low: String(low),
  close: String(close),
}));

function filled(): any {
  let n = 5000;
  const fill = (v: unknown): unknown => {
    if (v === '<uuid>') return uuid(++n);
    if (v === '<digest>') return digest(++n);
    if (v === '<timestamp>') return NOW;
    if (v === '<int>') return 0;
    if (Array.isArray(v)) return v.map(fill);
    if (v && typeof v === 'object') return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, fill(x)]));
    return v;
  };
  return fill(fresh);
}

/** OpenAI, Anthropic, Ollama, ... per role index (fresh-install `listModelProfiles.$rule`). */
const ROLE_PROVIDER = [0, 1, 4, 2, 0, 3, 0, 4, 5];

export function seed() {
  const data = filled();
  const providers = data.listProviders.items;
  const profiles = (data.getRunSnapshot.role_states as any[]).map((r, i) => {
    const provider = providers[ROLE_PROVIDER[i]!];
    return {
      profile_id: 'paper.' + r.role,
      role: r.role,
      index: i,
      name: r.name,
      duty: r.duty,
      allowed_tools: r.tools,
      published: {
        provider: provider.id,
        model: provider.models[0],
        reason: 'default',
        output: 1800,
        cap: '0.08',
        day: '3.00',
        timeout: 15,
        prompt: r.duty + '. Return a cited structured result.',
        fallback: '',
        tools: r.tools,
        rounds: 2,
        retries: 1,
        context: 8192,
        memory: 'Run and mandate',
        rev: 1,
        digest: digest(100 + i),
      },
      draft: null,
      draft_tested: false,
    };
  });
  const pins = profiles.map((p) => ({
    role: p.role,
    index: p.index,
    revision: 1,
    provider_id: p.published.provider,
    model: p.published.model,
    digest: p.published.digest,
  }));
  const run = { ...data.listRuns.items[0], decision_id: data.getDecision.decision_id, profile_pins: pins };
  data.listOrders.broker_read_at = null; // the simulator reports no broker read time
  return { data, profiles, run };
}
