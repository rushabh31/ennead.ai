/** Shared rules of the agents slice: provider presets, reasoning controls, profile identity, decimal display. */
import { api, type Schemas } from '../../api/client';
import { invalidateReads, useSharedRead } from '../../state/reads';
import { moneyStr } from '../../ui/format';

export type Provider = Schemas['Provider'];
export type ProviderType = Provider['type'];
export type Profile = Schemas['RoleProfile'];
export type ProfileInput = Schemas['ProfileInput'];
export type ControlKind = Schemas['ModelCapabilities']['reasoning']['kind'];

/** Mock `presets`: [first model, base URL, reasoning control kind]. */
export const presets: Record<ProviderType, readonly [model: string, endpoint: string, control: ControlKind]> = {
  OpenAI: ['openai-reasoning-demo', 'https://api.openai.com/v1', 'effort'],
  Anthropic: ['claude-adaptive-demo', 'https://api.anthropic.com', 'adaptive'],
  Google: ['gemini-thinking-demo', 'https://generativelanguage.googleapis.com', 'tokens'],
  OpenRouter: ['router-model-demo', 'https://openrouter.ai/api/v1', 'effort'],
  Ollama: ['local-research-demo', 'http://localhost:11434', 'toggle'],
  Groq: ['groq-reasoning-demo', 'https://api.groq.com/openai/v1', 'effort'],
  Custom: ['custom-model-demo', 'https://example.invalid/v1', 'none'],
};

export const sessionKeyLoaded = (p: Provider | undefined): boolean => p?.credential_label === 'Session key loaded';

/** Mock `providerReady`: verified, and a session provider needs its key. */
export const providerReady = (p: Provider | undefined): boolean =>
  !!p && p.verified && (p.credential !== 'session' || sessionKeyLoaded(p));

/* ---------- reasoning control ---------- */

export interface Reasoning {
  kind: ControlKind;
  label: string;
  values: string[];
  range?: { min?: number; max?: number } | null;
  help?: string | null;
}

const LABELS: Record<ControlKind, Reasoning['label']> = {
  effort: 'Reasoning effort',
  adaptive: 'Adaptive thinking effort',
  tokens: 'Thinking budget · tokens',
  toggle: 'Thinking mode',
  none: 'Reasoning control',
};
const VALUES: Record<ControlKind, string[]> = {
  effort: ['default', 'low', 'medium', 'high'],
  adaptive: ['default', 'low', 'medium', 'high'],
  tokens: [],
  toggle: ['default', 'enabled', 'disabled'],
  none: ['default'],
};

/** What the provider type implies until the server reports the model's own capability. */
export const presetReasoning = (type: ProviderType | undefined): Reasoning => {
  const kind = type ? presets[type][2] : 'none';
  return { kind, label: LABELS[kind], values: VALUES[kind] };
};

/** Capabilities of a provider's model change only when routing or a provider is published: cached until then. */
const CAPS = 'caps:';
export const resetCapabilities = () => invalidateReads(CAPS);
/** a refused capabilities read is tried again this late (the provider preset stands in meanwhile) */
const CAPS_RETRY_MS = 30_000;

/**
 * The reasoning control the server reports for a provider and model (the provider preset until it answers). One shared
 * read per provider and model for the whole tab: every row, dialog and screen that shows the model reuses it, and a
 * visit to Model routing or Agent Studio does not read it again.
 */
export function useReasoning(provider: Provider | undefined, model: string): Reasoning {
  const key = provider ? CAPS + provider.id + '|' + model : undefined;
  const { data: c } = useSharedRead(key, () => api.getModelCapabilities({ providerId: provider!.id, model }), Infinity, CAPS_RETRY_MS);
  if (!c) return presetReasoning(provider?.type);
  return {
    kind: c.reasoning.kind,
    label: c.reasoning.label,
    values: c.reasoning.allowed_values,
    range: c.reasoning.range,
    help: c.reasoning.help,
  };
}

/* ---------- profiles ---------- */

/** The editable fields of a stored configuration (without revision, digest and status). */
export function fieldsOf(p: NonNullable<Profile['draft']> | Profile['published']): ProfileInput {
  const { rev: _rev, digest: _digest, status: _status, ...fields } = p as Record<string, unknown>;
  return fields as unknown as ProfileInput;
}

/** Identity of a configuration, independent of key order and tool order. */
export const signature = (c: ProfileInput): string =>
  JSON.stringify([
    c.provider, c.model, c.reason, c.output, c.cap, c.day, c.timeout, c.prompt, c.fallback,
    [...c.tools].sort(), c.rounds, c.retries, c.context, c.memory,
  ]);

/** Decimal strings compared without arithmetic: is `a` smaller than `b`? */
export function decimalLess(a: string, b: string): boolean {
  const parts = (d: string): [string, string] => {
    const [i = '0', f = ''] = d.trim().split('.');
    return [i.replace(/^0+(?=\d)/, '') || '0', f];
  };
  const [ai, af] = parts(a);
  const [bi, bf] = parts(b);
  if (ai.length !== bi.length) return ai.length < bi.length;
  if (ai !== bi) return ai < bi;
  const n = Math.max(af.length, bf.length);
  return af.padEnd(n, '0') < bf.padEnd(n, '0');
}

/** "$27.24" or "−$0.16": a Decimal string for display, with the prototype's minus sign. */
export const plainMoney = (d: string): string => (d.trim().startsWith('-') ? '−' + moneyStr(d.trim().slice(1)) : moneyStr(d));
