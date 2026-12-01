/**
 * Data access and small display helpers of the `book` slice (orders, receipts, mandates, performance).
 * Everything the four screens read or call goes through this file, so a change in the store or the Room's
 * run selection touches one place. No money arithmetic: figures arrive as Decimal strings.
 */
import { api, type ApiError } from '../../api/client';
import { setUi } from '../../room/uiState';
import { go } from '../../routes';
import { useBookData as useBookState } from '../../state/book';
import { useLoad, useRefreshOnMove } from '../../state/hooks';
import { useStore, type StoreData, type StoreKey } from '../../state/store';
import { toast } from '../../shell/toast';
import { moneyStr, smoney } from '../../ui/format';

export { api };

/** how often a moving account projection re-reads a book screen's keys at most */
export const BOOK_REFRESH_MS = 5_000;

/**
 * The current book's data for these keys. Loads what is missing, and reads again whenever the account
 * projection (`summary.watermark`) moves, so a fill or a close shows up without a reload.
 */
export function useBookData<K extends StoreKey>(keys: K[]): Pick<StoreData, K> & {
  loading: boolean;
  errors: Partial<Record<StoreKey, string>>;
  refetch: (keys: StoreKey[]) => Promise<void>;
  accountId: string | undefined;
  env: 'paper' | 'live';
  locked: boolean;
} {
  const store = useStore();
  const book = useBookState();
  // opening a screen again reads its keys unless they were read within the freshness window (`useLoad`)
  const { loading, errors } = useLoad(keys);
  // a fill or a close moves the account projection (`summary.watermark`): read the keys again, at most every BOOK_REFRESH_MS
  useRefreshOnMove(store.summary?.watermark, () => store.refetch(keys), BOOK_REFRESH_MS);
  // a key the event stream invalidated (a fill, an exit) is not shown until it is read again: never a stale quantity or
  // amount presented as current; the screen shows its loading state for that moment
  const picked = Object.fromEntries(keys.map((k) => [k, store.refreshing?.[k] ? undefined : store[k]])) as Pick<StoreData, K>;
  return { ...picked, loading: loading || keys.some((k) => store.refreshing?.[k]), errors, refetch: (k) => store.refetch(k), accountId: store.accountId, env: book.env, locked: book.locked };
}

/** "Open in the Agent Room" (mock `openRun`): select the run, then go to the Room. */
export function openRun(runId: string): void {
  setUi({ runId });
  go('room');
}

/** Runs a call; a failure shows the server's message as the toast (mock `toast`). True on success. */
export async function attempt(action: () => Promise<unknown>): Promise<boolean> {
  try {
    await action();
    return true;
  } catch (error) {
    toast((error as ApiError).message);
    return false;
  }
}

export function download(value: unknown, filename: string): void {
  const url = URL.createObjectURL(new Blob([JSON.stringify(value, null, 2)], { type: 'application/json' }));
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1500);
}

const MINUS = '−';
/** True for a Decimal string below zero ("-0.00" is not). Sign only, no arithmetic. */
export const isNeg = (d: string): boolean => /^[-−]/.test(d.trim()) && /[1-9]/.test(d);
/** The mock's colour class for a signed figure: `pos` at or above zero, `neg` below. */
export const sign = (d: string): string => (isNeg(d) ? 'neg' : 'pos');
/** "−$0.84": a cost shown with a minus, from a non-negative Decimal string. */
export const minus = (formatted: string): string => MINUS + formatted;

const ET = new Intl.DateTimeFormat('en-GB', { hour: '2-digit', minute: '2-digit', hourCycle: 'h23', timeZone: 'America/New_York' });
/** "10:11 ET" for an ISO venue time (mock `clockAt(bar)+' ET'`). */
export const etClock = (iso: string): string => ET.format(new Date(iso)) + ' ET';

/** Pads a typed amount to two decimals by text ("25" -> "25.00"); anything else goes to the server as typed. */
export function dec2(raw: string): string {
  const s = raw.trim();
  const m = /^(\d+)(?:\.(\d{0,2}))?$/.exec(s);
  return m ? m[1] + '.' + (m[2] ?? '').padEnd(2, '0') : s;
}

/** Display of a Decimal string the contract marks optional: a dash when the server did not send it. */
export const m = (d: string | null | undefined): string => (d ? moneyStr(d) : '\u2014');
export const sm = (d: string | null | undefined): string => (d ? smoney(d) : '\u2014');
export const signOf = (d: string | null | undefined): string => (d ? sign(d) : 'pos');
