/**
 * The agents slice's only door to the data layer: store reads and routing/profile writes.
 * If the store keys or the generated operations change, this is the one file to touch.
 */
import { api, apiX } from '../../api/client';
import type { ModelCatalogEntry, ModelRoutingSummary, RoutingPreset, RoutingPublishResult } from '../../api/types';
import { useLoad } from '../../state/hooks';
import { useStore, type Mode, type StoreKey } from '../../state/store';
import { resetCapabilities, type ProfileInput } from './rules';

export type { ModelCatalogEntry, ModelRoutingSummary, RoutingPreset, RoutingPublishResult };

/** The store, typed by the data layer (no local copy of its shape, so drift shows up in tsc). */
export const useAgentsStore = useStore;
type RoutingStore = ReturnType<typeof useStore>;

/** Providers, role profiles, catalog traits, presets and the routing summary of the current book. */
export function useRouting() {
  const store = useAgentsStore();
  useLoad(['providers', 'profiles', 'catalog', 'presets', 'routingSummary']);
  const profiles = store.profiles ? [...store.profiles].sort((a, b) => a.index - b.index) : undefined;
  const failed = store.errors.profiles ?? store.errors.providers ?? store.errors.catalog ?? store.errors.presets ?? store.errors.routingSummary;
  return {
    mode: store.mode,
    providers: store.providers,
    profiles,
    catalog: store.catalog,
    presets: store.presets,
    summary: store.routingSummary,
    ready: !!(profiles && store.providers && store.catalog && store.presets && store.routingSummary),
    failed,
    refetch: store.refetch,
  };
}

/** Catalog entry of a provider's model (the catalog keys providers by lowercase type). */
export const traitsOf = (catalog: ModelCatalogEntry[], provider: { type: string } | undefined, model: string) =>
  catalog.find((c) => c.provider_type === provider?.type.toLowerCase() && c.model === model);

export const writes = {
  saveDraft: (profileId: string, input: ProfileInput) => api.saveProfileDraft({ profileId }, input),
  testDraft: (profileId: string, input: ProfileInput) => api.testProfileDraft({ profileId }, input),
  publish: (profileId: string, draftDigest: string) => api.publishProfile({ profileId }, { draft_digest: draftDigest }),
  stagePreset: (key: string, env: Mode) => apiX.stageModelRoutingPreset(key, env),
  discardStaged: (env: Mode) => apiX.discardModelRouting(env),
  publishRouting: (env: Mode): Promise<RoutingPublishResult> => apiX.publishModelRouting(env),
};

/** after a routing or provider write: the model capabilities may have changed with it */
export const refetchRouting = (refetch: RoutingStore['refetch']) => (
  resetCapabilities(),
  refetch(['profiles', 'providers', 'routingSummary', 'activity'] as StoreKey[])
);

/** Pips of the cost trait (1-5): the catalogue's own `cost_level`. */
export const costLevel = (entry: ModelCatalogEntry | undefined): number => entry?.cost_level ?? 1;
