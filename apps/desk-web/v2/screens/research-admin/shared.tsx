/** Local helpers for the research and admin screens. No imports from the old component set. */
import { useEffect, useState, type DependencyList, type ReactNode } from 'react';
import { api } from '../../../src/api/client';
import { copy } from '../../../src/copy';
import { toast } from '../../../src/shell/toast';
import { Empty, Label, Notice, Skeleton } from '../../design/primitives';
import './research-admin.css';

export const LOADING = 'Loading…';
export const SAVED = 'Saved to this workspace';

export const errorMessage = (error: unknown): string => (error instanceof Error ? error.message : String(error));
export const toastError = (error: unknown): void => toast(errorMessage(error));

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
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [enabled, ...deps]);
  return state;
}

/** Shows children once data is there; a skeleton while it loads; the read's message if it failed. */
export function Wait<T>({
  data,
  error,
  lines = 3,
  children,
}: {
  data: T | undefined;
  error?: string;
  lines?: number;
  children: (data: T) => ReactNode;
}) {
  if (data !== undefined) return <>{children(data)}</>;
  return error ? <Notice tone="loss">{error}</Notice> : <Skeleton lines={lines} />;
}

export function download(value: unknown, filename: string): void {
  const url = URL.createObjectURL(new Blob([JSON.stringify(value, null, 2)], { type: 'application/json' }));
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1500);
}

export async function exportActivity(): Promise<void> {
  try {
    download(await api.exportActivity({}), copy.audit.filename);
  } catch (error) {
    toastError(error);
  }
}

/** A labelled control with help text and an inline error. */
export function FieldH({
  label,
  help,
  error,
  children,
}: {
  label: ReactNode;
  help?: ReactNode;
  error?: ReactNode;
  children: ReactNode;
}) {
  return (
    <label className="d-field">
      <span>{label}</span>
      {children}
      {error ? (
        <small className="ra-err" role="alert">
          {error}
        </small>
      ) : help ? (
        <small className="ra-help">{help}</small>
      ) : null}
    </label>
  );
}

export const Opts = ({ options }: { options: readonly (string | readonly [string, string])[] }) => (
  <>
    {options.map((o) => {
      const [value, label] = typeof o === 'string' ? [o, o] : o;
      return (
        <option key={value} value={value}>
          {label}
        </option>
      );
    })}
  </>
);

export const Fact = ({ l, children }: { l: ReactNode; children: ReactNode }) => (
  <div>
    <dt>
      <Label>{l}</Label>
    </dt>
    <dd>{children}</dd>
  </div>
);

export const Facts = ({ children }: { children: ReactNode }) => <dl className="ra-facts">{children}</dl>;

export const Waiting = ({ error }: { error?: string }) => (error ? <Notice tone="loss">{error}</Notice> : <Skeleton lines={4} />);

export { Empty };
