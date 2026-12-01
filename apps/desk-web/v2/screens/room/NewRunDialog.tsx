/** Start research run: mandate and market snapshot. Ported from the old dialog. */
import { useRef, useState, type FormEvent } from 'react';
import { api, type Schemas } from '../../../src/api/client';
import { setUi } from '../../../src/room/uiState';
import { toast } from '../../../src/shell/toast';
import { useStore } from '../../../src/state/store';
import { nonce } from '../../../src/ui/format';
import { Actions, Button, Dialog, Field, Notice, Select, Skeleton } from '../../design/primitives';
import { errorMessage } from './Transport';

const FIXTURES: Record<string, Schemas['FixtureId']> = {
  'Earnings session': 'earnings-session',
  'Wide-spread session': 'wide-spread-session',
};

export function NewRunDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  return (
    <Dialog open={open} title="Start research run" onClose={onClose}>
      {open ? <Body onClose={onClose} /> : null}
    </Dialog>
  );
}

function Body({ onClose }: { onClose: () => void }) {
  const { mandates, refetch, errors } = useStore();
  const [pending, setPending] = useState(false);
  const attempt = useRef({ signature: '', key: '' });
  if (!mandates) return errors?.mandates ? <Notice tone="loss">{errors.mandates}</Notice> : <Skeleton lines={3} />;

  const submit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const data = new FormData(e.currentTarget);
    const mandateId = String(data.get('mandate'));
    const fixture = FIXTURES[String(data.get('fixture'))]!;
    // a retry of the same request reuses its key
    const signature = mandateId + '|' + fixture;
    if (attempt.current.signature !== signature) attempt.current = { signature, key: nonce() };
    setPending(true);
    try {
      const run = await api.startRun(
        { mandateId },
        { fixture, variant: 'full_team', pace_mode: 'stream', trigger: 'manual', seed: 42 },
        { idempotencyKey: attempt.current.key },
      );
      setUi({ runId: run.run_id, startedRunId: run.run_id, reload: Date.now() });
      void refetch(['runs', 'summary', 'activity', 'candidates']);
      toast(run.status === 'Abstained' ? 'Research gate blocked entry' : 'Paper research stream started');
      onClose();
    } catch (error) {
      toast(errorMessage(error));
      setPending(false);
    }
  };

  return (
    <form id="runForm" onSubmit={submit} className="rm-form">
      <Field label="Mandate">
        <Select name="mandate" defaultValue={mandates[0]?.mandate_id}>
          {mandates.map((m) => (
            <option key={m.mandate_id} value={m.mandate_id}>
              {m.name + (m.paused ? ' · Paused' : '')}
            </option>
          ))}
        </Select>
      </Field>
      <Field label="Market snapshot">
        <Select name="fixture" defaultValue="Earnings session">
          {Object.keys(FIXTURES).map((k) => (
            <option key={k}>{k}</option>
          ))}
        </Select>
      </Field>
      <Notice>Runs use frozen market evidence and simulated model responses. The current profile revision for each of the nine roles is recorded with the run.</Notice>
      <Actions>
        <Button onClick={onClose}>Cancel</Button>
        <Button type="submit" kind="primary" busy={pending}>
          Start fixture run
        </Button>
      </Actions>
    </form>
  );
}
