/** Small helpers shared by the F2 screens and dialogs. */
import { createElement, useEffect, useState, type DependencyList } from 'react';
import { useStore } from '../state/store';
import { toast } from '../shell/toast';
import { money } from '../ui/format';
import { Empty, Notice } from '../ui/primitives';

export const LOADING = 'Loading…';
export const SAVED = 'Saved to this workspace';

export const errorMessage = (error: unknown): string => (error instanceof Error ? error.message : String(error));

export const toastError = (error: unknown): void => toast(errorMessage(error));

/** Decimal string as money, with the prototype's typographic minus sign. */
export const signedMoney = (value: string): string => {
  // text only: the sign is read from the string, never through a float (R5-10)
  const v = value.trim();
  const negative = v.startsWith('-') && !/^-0*\.?0*$/.test(v);
  return negative ? '−' + money(v.slice(1)) : money(v.replace(/^[-+]/, ''));
};

/** What stands in for data that has not arrived: the loading state, or the failed read's message. */
export const waiting = (error: string | undefined) =>
  error ? createElement(Notice, null, error) : createElement(Empty, null, LOADING);

/** Loads when `enabled`; keeps the previous data while the next load is in flight. */
export function useLoad<T>(load: () => Promise<T>, deps: DependencyList, enabled = true) {
  const [state, setState] = useState<{ data?: T; error?: string }>({});
  useEffect(() => {
    if (!enabled) return;
    let alive = true;
    load().then(
      (data) => alive && setState({ data }),
      (error: unknown) => alive && setState((s) => ({ ...s, error: errorMessage(error) })),
    );
    return () => {
      alive = false;
    };
  }, [enabled, ...deps]);
  return state;
}

/** The account of the paper workspace. */
export function useAccountId(): string | undefined {
  const { summary, me } = useStore();
  return summary?.account_id ?? me?.accounts.find((a) => a.environment === 'paper')?.account_id;
}
