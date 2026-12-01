import { useStore } from '../../../src/state/store';

/** The account of the paper workspace. */
export function useAccountIdLocal(): string | undefined {
  const { summary, me } = useStore();
  return summary?.account_id ?? me?.accounts.find((a) => a.environment === 'paper')?.account_id;
}
