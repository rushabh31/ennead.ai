/**
 * Ask the desk (mock `askOpen`, `askRender`, `askSend`): the dialog body, its thread and the three entry points'
 * opener. Every answer comes from the deterministic router over the server's reads (router.ts, data.ts, answer.tsx);
 * there is no model text and no money arithmetic in the browser.
 */
import { useEffect, useLayoutEffect, useRef, type FormEvent } from 'react';
import { copy } from '../../copy';
import { ROLE_NAMES } from '../../room/data';
import { setRoomView } from '../../room/uiState';
import { go } from '../../routes';
import { openCandidate } from '../../screens/desk/OppRows';
import { openRun } from '../../screens/desk/data';
import { openFlatten } from '../../screens/book/FlattenDialog';
import { useActions } from '../../state/actions';
import { useStore } from '../../state/store';
import { useTheme } from '../../theme/theme';
import { AGlyph, Btn, LinkTo, agentColor } from '../../ui/primitives';
import { closeDialog, openDialog } from '../dialog';
import { toast } from '../toast';
import { runAskAction, type AskAction, type AskActionDeps } from './actions';
import { answerFor, errorAnswer } from './answer';
import { applyPlanEditSeam, loadAskData, retrying, useAskDeps, type AskDeps } from './data';
import { pushAsk, useAskLog, type AskEntry } from './log';
import { routeAsk } from './router';

/** Opens Ask. `opener` gets focus back on close (the `.cmd` or `.fab` button; Ctrl/Cmd+K passes none). */
export function openAsk(opener?: HTMLElement | null): void {
  openDialog(copy.ask.title, <AskDialog />, { focus: '#askInput', returnTo: opener ?? undefined });
}

/** questions run one after another, so answers stay in question order */
let queue: Promise<void> = Promise.resolve();

/** Routes and answers one question: the run's symbol and the candidates are read first, so routing sees them. */
export async function answerQuestion(q: string, given: AskDeps) {
  let deps = retrying(given);
  const run = deps.run;
  if (run && !run.symbol) {
    // a fixture run's symbol is in its snapshot only: take it from the read itself, not from a re-rendered ref
    const snap = await deps.snapshot(run.run_id).catch(() => undefined);
    const symbol = snap?.instrument?.symbol;
    if (symbol) deps = { ...deps, run: { ...run, symbol, status: snap?.run?.status ?? run.status } };
  }
  const candidates = await deps.candidates().catch(() => []);
  const intent = routeAsk(q, { symbol: deps.run?.symbol ?? '', candidates });
  return answerFor(intent, await loadAskData(intent, deps));
}

export function askSend(raw: string, deps: { current: AskDeps }): void {
  const q = raw.trim();
  if (!q) return;
  // a question is drawn when its turn comes, so its answer always follows it (no node is drawn while a read is open)
  queue = queue
    .then(() => {
      pushAsk({ q });
      return answerQuestion(q, deps.current);
    })
    .then(
      (a) => pushAsk({ a }),
      (e: unknown) => pushAsk({ a: errorAnswer(e instanceof Error && e.message ? e.message : copy.common.requestFailed) }),
    );
}

const ACTION_VIEW: Record<AskAction['do'], { label?: string; style: string }> = {
  askApply: { label: 'Apply to the proposal', style: 'primary sm' },
  openRun: { style: 'sm' },
  candidate: { style: 'sm' },
  askEvidence: { label: 'Open the full evidence', style: 'primary sm' },
  askTeam: { label: 'See it on the team map', style: 'sm' },
  flatten: { style: 'danger sm' },
  guardPause: { label: 'Pause all entries', style: 'danger sm' },
  link: { style: 'sm' },
};

function ActionView({ a, run }: { a: AskAction; run: (a: AskAction) => void }) {
  if (a.do === 'link') return <LinkTo label={a.label} route={a.route} style_="sm" />;
  const v = ACTION_VIEW[a.do];
  const [label, style, arg] =
    a.do === 'askApply'
      ? // the mock prints the level as a number ("stop|49.6"): same text, trailing zeros dropped from the grid string
        [v.label, v.style, a.kind + '|' + a.price.replace(/(\.\d*?)0+$/, '$1').replace(/\.$/, '')]
      : a.do === 'openRun'
        ? [a.label, a.style, a.displayId]
        : a.do === 'candidate'
          ? ['Inspect ' + a.sym, v.style, a.sym]
          : a.do === 'flatten'
            ? [a.label, v.style, a.displayId]
            : [v.label, v.style, ''];
  return <Btn label={label} action={a.do} style_={style} arg={arg} onClick={() => run(a)} />;
}

export function AskEntryView({ e, run }: { e: AskEntry; run: (a: AskAction) => void }) {
  const { theme } = useTheme();
  if ('q' in e) return <div className="askq">{e.q}</div>;
  const { role, body, actions } = e.a;
  return (
    <div className="aska">
      <AGlyph role={role} cls="lg" />
      <div>
        <div className="who" style={{ color: agentColor(role, theme) }}>
          {ROLE_NAMES[role] ?? ''}
        </div>
        <div className="body">
          {body}
          {actions.length ? (
            <div className="formactions" style={{ marginTop: 8 }}>
              {actions.map((a, i) => (
                <ActionView key={i} a={a} run={run} />
              ))}
            </div>
          ) : null}
        </div>
      </div>
    </div>
  );
}

export function AskDialog() {
  const log = useAskLog();
  const deps = useAskDeps();
  const store = useStore();
  const actions = useActions();
  const thread = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const storeRef = useRef(store);
  storeRef.current = store;

  // after each push the thread shows its end and the input keeps focus (mock `askSend`); scrollTop is set directly
  useLayoutEffect(() => {
    if (thread.current) thread.current.scrollTop = thread.current.scrollHeight;
  }, [log.length]);
  useEffect(() => {
    if (log.length && document.activeElement !== input.current && document.querySelector('#dialog')?.contains(document.activeElement)) input.current?.focus();
  }, [log.length]);

  const actionDeps: AskActionDeps = {
    applyPlanEdit: applyPlanEditSeam,
    setRoomView,
    openRun,
    openCandidate: (sym) => {
      void deps.current
        .candidates()
        .then((list) => list.find((c) => c.sym === sym))
        .then((c) => (c ? openCandidate(c) : toast(copy.common.requestFailed)), () => toast(copy.common.requestFailed));
    },
    openFlatten: (runId) => {
      const s = storeRef.current;
      // openFlatten reads the journal fresh when the cached row is missing or from before the last fill
      if (s.accountId) void openFlatten(s.accountId, s.orders?.items.find((i) => i.run_id === runId) ?? { run_id: runId });
      else toast('Nothing to flatten.');
    },
    pauseEntries: () => actions.setEntriesPaused(true, storeRef.current.mode, copy.ask.pauseReason).then(() => undefined),
    closeDialog,
    go,
    toast,
    say: (text) => pushAsk({ a: { role: 6, body: <p>{text}</p>, actions: [] } }),
    messages: { applied: copy.ask.applied, paused: copy.ask.paused },
  };
  const run = (a: AskAction) => void runAskAction(a, actionDeps);

  const submit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const field = input.current;
    askSend(field?.value ?? '', deps);
    if (field) field.value = '';
    field?.focus();
  };

  return (
    <>
      <p className="dim" style={{ fontSize: 12, margin: '0 0 10px' }}>
        {copy.ask.intro}
      </p>
      <div className="askthread" id="askThread" aria-live="polite" ref={thread}>
        {log.map((e) => (
          <AskEntryView key={e.id} e={e} run={run} />
        ))}
      </div>
      <div className="chips">
        {copy.ask.chips.map((c) => (
          <button
            key={c}
            type="button"
            className="chipbtn"
            data-do="askChip"
            data-arg={c}
            onClick={() => {
              askSend(c, deps);
              input.current?.focus();
            }}
          >
            {c}
          </button>
        ))}
      </div>
      <form id="askForm" className="askform" onSubmit={submit}>
        <label className="sr" htmlFor="askInput">
          {copy.ask.label}
        </label>
        <input id="askInput" name="ask" autoComplete="off" placeholder={copy.ask.placeholder} ref={input} />
        <button type="submit" className="btn primary">
          {copy.ask.submit}
        </button>
      </form>
    </>
  );
}
