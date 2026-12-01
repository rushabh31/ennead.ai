/** Agent profiles and research evidence: the old role audit, with Evidence, Tools and Costs. */
import type { Schemas } from '../../../src/api/client';
import type { Snapshot } from '../../../src/room/model';
import { setUi, useUi } from '../../../src/room/uiState';
import { moneyStr } from '../../../src/ui/format';
import { Button, Empty, Panel, Pill, Row } from '../../design/primitives';

type RoleState = Schemas['RoleState'];
type Payload = Schemas['event-envelope.v1']['payload'] & { role?: string };
const NOT_REPORTED = 'Not reported';

function phaseOf(role: RoleState, snapshot: Snapshot): string {
  if (role.index === 6 && snapshot.decision?.status === 'expired') return 'Expired';
  if (snapshot.run.status === 'Researching') {
    if (role.swimlane_state === 'queued') return 'Queued';
    if (role.swimlane_state === 'evaluating' || role.swimlane_state === 'reading') return 'Evaluating';
  }
  return role.phase;
}

const utc = (value: string) => new Date(value).toISOString().replace('T', ' ').replace(/(\.\d+)?Z$/, ' UTC');
const tokens = (n: number | null | undefined) => (n == null ? null : n.toLocaleString('en-US'));
const ms = (n: number | null | undefined) => (n == null ? NOT_REPORTED : n + ' ms');

/** The spec's header questions. */
export function runAnswers(snapshot: Snapshot): [string, string][] {
  const { settled, pending_attempts } = snapshot.spend;
  return [
    ['Waiting for', snapshot.waiting_for ?? 'Nothing'],
    ['Spent so far', moneyStr(settled) + (pending_attempts ? ` · ${pending_attempts} pending` : '')],
    ['Live action', 'None. Live execution is disconnected in this release.'],
  ];
}

function Disclosures({ role, snapshot }: { role: RoleState; snapshot: Snapshot }) {
  const events = snapshot.events.filter((e) => e.producer === 'research.' + role.role || (e.payload as Payload).role === role.role);
  const payloads = events.map((e) => e.payload as Payload);
  const details = new Map(payloads.flatMap((p) => p.evidence ?? []).map((x) => [x.ref, x]));
  const refs = [...new Set([...events.flatMap((e) => e.evidence_refs), ...details.keys()])];
  const calls = payloads.flatMap((p) => p.tool_calls ?? []);
  const reasoning = payloads.find((p) => p.reasoning_tokens != null)?.reasoning_tokens;
  return (
    <>
      <details>
        <summary>Evidence</summary>
        {refs.length ? (
          refs.map((ref) => {
            const item = details.get(ref);
            const observed = item?.observed_at ? utc(item.observed_at) : 'Observed time not reported';
            return <Row key={ref} l={ref} r={`${item?.publisher ?? 'Publisher not reported'} · ${observed} · Untrusted source text`} />;
          })
        ) : (
          <Empty>No pinned evidence for this role.</Empty>
        )}
      </details>
      <details>
        <summary>Tools</summary>
        {calls.length ? calls.map((c, i) => <Row key={i} l={c.tool} r={`${c.result_id ?? NOT_REPORTED} · ${ms(c.latency_ms)}`} />) : <Empty>No tool calls reported.</Empty>}
      </details>
      <details>
        <summary>Costs</summary>
        <Row l="Finality" r={role.cost == null ? 'Pending' : 'Final'} />
        <Row l="Input / output / reasoning tokens" r={`${tokens(role.input_tokens) ?? 'Pending'} / ${tokens(role.output_tokens) ?? 'Pending'} / ${tokens(reasoning) ?? NOT_REPORTED}`} />
        <Row l="Attributed cost" r={role.cost == null ? 'Pending' : moneyStr(role.cost)} />
        <Row l="Wall time / model latency" r={`${ms(role.wall_ms)} / ${ms(role.model_latency_ms)}`} />
      </details>
    </>
  );
}

export function RoleAudit({ snapshot, open, onToggle }: { snapshot: Snapshot; open: boolean; onToggle: (open: boolean) => void }) {
  const { traceRole } = useUi();
  const states = snapshot.role_states;
  const role = states.find((r) => r.index === traceRole) ?? states[0];
  return (
    <details className="rm-audit" id="rm-audit" open={open} onToggle={(e) => onToggle(e.currentTarget.open)}>
      <summary>Agent profiles and research evidence</summary>
      {!role ? (
        <Empty>No role activity recorded for this run.</Empty>
      ) : (
        <div className="rm-audit-grid">
          <Panel label="Decision timeline" flush>
            <ul className="rm-picks">
              {states.map((r) => (
                <li key={r.index}>
                  <button type="button" data-picked={r === role || undefined} onClick={() => setUi({ traceRole: r.index })}>
                    <b>{r.name}</b>
                    <small>{r.index < 7 ? 'Evidence recorded' : r.index === 7 ? 'Position supervision' : 'Outcome attribution'}</small>
                  </button>
                </li>
              ))}
            </ul>
          </Panel>
          <Panel label="Evidence inspector">
            <Pill tone={phaseOf(role, snapshot) === 'Complete' ? 'gain' : 'neutral'}>{phaseOf(role, snapshot)}</Pill>
            <h3 className="rm-role-name">{role.name}</h3>
            <p className="rm-muted">{role.one_line}</p>
            <Row l="Source" r={role.source} />
            <Row l="Profile revision" r={'v' + role.profile_revision} />
            <Row l="Resolved model" r={role.model} />
            <Row l="Tool access" r={role.tool_count + ' tools'} />
            <Row l="Input / output tokens" r={role.input_tokens != null && role.output_tokens != null ? `${tokens(role.input_tokens)} / ${tokens(role.output_tokens)}` : 'Pending'} />
            <Row l="Attributed model cost" r={role.cost == null ? 'Pending' : moneyStr(role.cost)} />
            <Row l="Usage source" r={role.usage_source} />
            {open ? <Disclosures role={role} snapshot={snapshot} /> : null}
            <details>
              <summary>Developer event</summary>
              <pre>{JSON.stringify({ run: snapshot.run.display_id, role: role.name, phase: phaseOf(role, snapshot), source: 'synthetic', profile_revision: role.profile_revision, tools: role.tools }, null, 2)}</pre>
            </details>
            <div className="rm-actions">
              <Button
                onClick={() => {
                  setUi({ agent: role.index });
                  location.hash = 'studio';
                }}
              >
                Configure agent
              </Button>
            </div>
          </Panel>
        </div>
      )}
    </details>
  );
}
