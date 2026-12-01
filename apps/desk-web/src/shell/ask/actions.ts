/**
 * Ask the desk: the closed whitelist of answer actions (E §5).
 *
 * Ask never approves or declines, never executes a flatten, never unlocks live access and never sends a write that
 * moves a trade. The only server write is `guardPause`, which only ever pauses (the server can refuse it). `askApply`
 * sets C's client-side draft and nothing else. Every effect is injected through `AskActionDeps`, so this file imports
 * no API client and no module that can move a trade (guarded by ask-invariants.test.ts).
 */
import type { RouteKey } from '../../routes';

export type AskAction =
  | { do: 'askApply'; runId: string; kind: 'stop' | 't2'; price: string }
  | { do: 'openRun'; runId: string; displayId: string; label: string; style: string }
  | { do: 'candidate'; sym: string }
  | { do: 'askEvidence' }
  | { do: 'askTeam' }
  | { do: 'flatten'; runId: string; displayId: string; label: string }
  | { do: 'guardPause' }
  | { do: 'link'; route: RouteKey; label: string };

/** Every `do` an Ask answer can carry. Nothing else is ever rendered or run. */
export const ASK_ACTIONS = ['askApply', 'openRun', 'candidate', 'askEvidence', 'askTeam', 'flatten', 'guardPause', 'link'] as const;

export interface AskActionDeps {
  /** C's `applyPlanEdit`: sets the draft only, no network */
  applyPlanEdit(runId: string, kind: 'stop' | 't2', price: string): { ok: true } | { ok: false; reason: string };
  /** C's `setRoomView` */
  setRoomView(v: 'live' | 'evidence' | 'team', o?: { crewSel?: number | null }): void;
  /** B's `openRun`: select the run, show the Agent Room */
  openRun(runId: string): void;
  /** the existing candidate dialog */
  openCandidate(sym: string): void;
  /** the existing flatten review (`previewFlatten`); nothing executes until the person confirms there */
  openFlatten(runId: string): void;
  /** `useActions().setEntriesPaused(true, …)`: Ask passes only `true` */
  pauseEntries(): Promise<void>;
  closeDialog(): void;
  go(route: RouteKey): void;
  toast(message: string): void;
  /** appends a role 6 answer to the thread (an apply the grid refused) */
  say(text: string): void;
  messages: { applied: string; paused: string };
}

export async function runAskAction(a: AskAction, deps: AskActionDeps): Promise<void> {
  switch (a.do) {
    case 'askApply': {
      const res = deps.applyPlanEdit(a.runId, a.kind, a.price);
      if (!res.ok) return deps.say(res.reason);
      deps.closeDialog();
      deps.setRoomView('live');
      deps.go('room');
      deps.toast(deps.messages.applied);
      return;
    }
    case 'openRun':
      return deps.openRun(a.runId);
    case 'candidate':
      return deps.openCandidate(a.sym);
    case 'askEvidence':
      deps.closeDialog();
      deps.setRoomView('evidence');
      return deps.go('room');
    case 'askTeam':
      deps.closeDialog();
      deps.setRoomView('team', { crewSel: 5 });
      return deps.go('room');
    case 'flatten':
      return deps.openFlatten(a.runId);
    case 'guardPause':
      try {
        await deps.pauseEntries();
        deps.toast(deps.messages.paused);
      } catch (e) {
        deps.toast(e instanceof Error ? e.message : String(e));
      }
      return;
    case 'link':
      // a plain anchor: the shell's click listener closes the dialog and the hash change navigates
      return;
  }
}
