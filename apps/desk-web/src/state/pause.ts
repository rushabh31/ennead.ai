/** The one pause rule: what a mandate shows, and when the whole book counts as paused. */
interface PauseAccount {
  paused?: boolean | null;
}
interface PauseMandate {
  paused?: boolean | null;
}

/** A mandate is paused when it is, or when its account is. */
export const mandatePaused = (m: PauseMandate, account?: PauseAccount | null): boolean => !!(m.paused || account?.paused);

/** The book is "all paused" when the account is, or every mandate is. No mandates: not paused. */
export const allEntriesPaused = (account: PauseAccount | null | undefined, mandates: readonly PauseMandate[] | undefined): boolean =>
  !!account?.paused || (!!mandates?.length && mandates.every((m) => !!m.paused));
