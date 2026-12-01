import { useEffect, useState, type DependencyList } from 'react';
import { errorMessage } from './Transport';

/** Loads once per dependency change and keeps the previous data while the next load is in flight. */
export function useLoadOnce<T>(load: () => Promise<T>, deps: DependencyList) {
  const [state, setState] = useState<{ data?: T; error?: string }>({});
  useEffect(() => {
    let alive = true;
    load().then(
      (data) => alive && setState({ data }),
      (error: unknown) => alive && setState((s) => ({ ...s, error: errorMessage(error) })),
    );
    return () => {
      alive = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, deps);
  return state;
}
