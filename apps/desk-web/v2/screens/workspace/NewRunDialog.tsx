/** Start research run (port of src/components/NewRunDialog.tsx). The strings are the old screen's, verbatim. */
import { useRef, useState, type FormEvent } from 'react';
import { api, type Schemas } from '../../../src/api/client';
import { setUi } from '../../../src/room/uiState';
import { go } from '../../../src/routes';
import { toast } from '../../../src/shell/toast';
import { useStore } from '../../../src/state/store';
import { nonce } from '../../../src/ui/format';
import { Actions, Button, Dialog, Field, Notice, Select } from '../../design/primitives';
import { Waiting } from './common';

const FIXTURES: Record<string, Schemas['FixtureId']> = {
  'Earnings session': 'earnings-session',
  'Wide-spread session': 'wide-spread-session',
};

export function NewRunDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { mandates, refetch, errors } = useStore();
  const [pending, setPending] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const attempt = useRef({ signature: '', key: '' });

  const submit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const data = new FormData(e.currentTarget);
    const mandateId = String(data.get('mandate'));
    const fixture = FIXTURES[String(data.get('fixture'))]!;
    // a retry of the same request reuses its key
    const signature = mandateId + '|' + fixture;
    if (attempt.current.signature !== signature) attempt.current = { signature, key: nonce() };
    setPending(true);
    setFailure(null);
    try {
      const run = await api.startRun(
        { mandateId },
        { fixture, variant: 'full_team', pace_mode: 'stream', trigger: 'manual', seed: 42 },
        { idempotencyKey: attempt.current.key },
      );
      setUi({ runId: run.run_id, startedRunId: run.run_id, reload: Date.now() });
      onClose();
      go('room');
      void refetch(['runs', 'summary', 'activity', 'candidates']);
      toast(run.status === 'Abstained' ? 'Research gate blocked entry' : 'Paper research stream started');
    } catch (error) {
      const message = (error as Error).message;
      setFailure(message);
      toast(message);
    }
    setPending(false);
  };

  return (
    <Dialog open={open} title="Start research run" onClose={onClose}>
      <Waiting data={mandates} error={errors?.mandates} lines={3}>
        {(list) =>
          list.length ? (
            <form className="w-form" onSubmit={submit}>
              <Field label="Mandate">
                <Select name="mandate" defaultValue={list[0]?.mandate_id}>
                  {list.map((m) => (
                    <option key={m.mandate_id} value={m.mandate_id}>
                      {m.name + (m.paused ? ' · Paused' : '')}
                    </option>
                  ))}
                </Select>
              </Field>
              <Field label="Market snapshot">
                <Select name="fixture" defaultValue="Earnings session">
                  {Object.keys(FIXTURES).map((o) => (
                    <option key={o}>{o}</option>
                  ))}
                </Select>
              </Field>
              <Notice>
                Runs use frozen market evidence and simulated model responses. The current profile revision for each of the nine roles is recorded with the run.
              </Notice>
              {failure ? <Notice tone="loss">{failure}</Notice> : null}
              <Actions>
                <Button onClick={onClose}>Cancel</Button>
                <Button type="submit" kind="primary" busy={pending}>
                  Start fixture run
                </Button>
              </Actions>
            </form>
          ) : (
            <Notice tone="plan">Create a mandate first. A run needs one to know its capital and limits.</Notice>
          )
        }
      </Waiting>
    </Dialog>
  );
}
