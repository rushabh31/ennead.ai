# The team in the trade: position monitor wake and agent exit (frozen interface, 2026-12-01)

After a team run's entry fills, the position monitor agent wakes once (job `run.watch`, already
enqueued by the desk when the position opens), reads the position and either holds or asks the
desk to exit. An exit only ever reduces risk. Rust executes it through the same path as the
supervisor's own exits; the agent never places an order. Paper book only.

## Internal API (`contracts/openapi/internal.v1.yaml`, service token)

`POST /internal/v1/runs/{runId}/exit` — operationId `requestRunExit`
- body: `{ "quantity": int >= 1, "reason": string 1..200 }`
- 200: `{ "queued": true, "quantity": int }` — a sell exit for `quantity` shares of the run's open
  position was queued for the account worker, exactly as the position supervisor queues a
  rule exit (same command/intent path, same protection clamp), marked as requested by the team
  (rule name `agent_exit`). No tape template exists for it, so no tape row. The trace event is
  `position.reviewed` (producer `account.supervisor`, key `agent_exit`, payload rule
  `agent_exit`), not `exit.triggered`: the supervisor skips all rule evaluation for a bar that
  already has an `exit.triggered`, so a partial agent exit must not use that kind. An agent
  exit never suppresses the supervisor's own rules: a due time stop, target or trailing exit
  still fires on the same bar for the shares left (`open = held - pending`).
- Idempotent per run: one agent exit per run (`dedupe` on the run); a repeat returns the stored
  result and queues nothing (the stored quantity is always >= 1; an unreadable record is 409).
- 404 unknown run; 403 `LIVE_DISABLED` when the run is not in the paper book; 409 `CONFLICT` when
  the run holds no shares or an exit for the whole position is already pending; 422 when
  `quantity` exceeds the shares held.
- Never raises size, never touches the stop, never cancels protection except through the
  existing clamp that keeps exits within the shares held.

The run's position is already part of `getRunContext` (`position`); no new read is added.

## Worker

- `InternalApi.request_run_exit(tenant_id, run_id, quantity, reason) -> dict`.
- `ApiBackend.position()` reads a fresh `getRunContext` (the position at wake time, not at run
  start); `ApiBackend.request_exit` calls `request_run_exit` (no longer `NotAvailable`).
- `dispatch.watch_run(api, gateway, settings, checkpointer, tenant_id, run_id, lease_epoch) -> bool`
  for job `run.watch`: False when the run has no team thread (the fixed graph's job). Otherwise
  wake the position monitor on the team thread (`team.watch`) and run to its end. A question it
  asks goes through the team question channel like any other.
- Fixture monitor script: `get_position`, a `note` with what it saw, `finish` (hold; the Rust
  supervisor keeps the stop and exits). Drill `DESK_TEAM_FIXTURE_EXIT=all`: after `get_position`
  it calls `request_exit` for all shares held, then finishes.
- `cli.py`: `run.watch` goes to the team path first; unchanged for runs without a team thread.
