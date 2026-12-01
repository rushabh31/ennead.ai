/**
 * Light (default) / dark theme. Sets `document.documentElement.dataset.theme` like the reference mock.
 *
 * Persistence: the workspace Preferences contract has no theme field, so the choice lives in
 * localStorage under `ennead-theme`. Move it to Preferences when the contract grows one.
 */
import { useSyncExternalStore } from 'react';

export type Theme = 'light' | 'dark';

export const THEME_KEY = 'ennead-theme';

const read = (): Theme => {
  try {
    return localStorage.getItem(THEME_KEY) === 'dark' ? 'dark' : 'light';
  } catch {
    return 'light';
  }
};

let current: Theme = read();
const listeners = new Set<() => void>();

const apply = (): void => {
  if (typeof document !== 'undefined') document.documentElement.dataset.theme = current;
};

export const getTheme = (): Theme => current;

export function setTheme(next: Theme): void {
  if (next !== 'light' && next !== 'dark') return;
  current = next;
  try {
    localStorage.setItem(THEME_KEY, next);
  } catch {
    // storage may be unavailable (private mode); the choice then lasts for the session
  }
  apply();
  listeners.forEach((l) => l());
}

export const toggleTheme = (): void => setTheme(current === 'light' ? 'dark' : 'light');

/** Re-reads storage and applies it. Call once at start-up (and from tests after resetting storage). */
export function initTheme(): Theme {
  current = read();
  apply();
  listeners.forEach((l) => l());
  return current;
}

const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => void listeners.delete(l);
};

export function useTheme(): { theme: Theme; setTheme: (t: Theme) => void; toggleTheme: () => void } {
  const theme = useSyncExternalStore(subscribe, getTheme, getTheme);
  return { theme, setTheme, toggleTheme };
}
