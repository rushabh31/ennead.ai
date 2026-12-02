# Team questions: a person answers the autonomous team (frozen interface, 2026-12-01)

The autonomous team (`services/research-worker/src/research_worker/autonomy/`) pauses when code
decides a person must answer (`HumanRequest`: an agent question, a budget request, an off-top
strategy, a hard objection override, a lesson). This adds the channel: the worker stores the
question on the desk, a person answers through the public API, and the answer resumes the team.
No answer by the deadline applies the question's safe default.

Paper book only. Team runs are paper only (`autonomy/dispatch.py`); the server refuses a question
for a run in the live book with 403 `LIVE_DISABLED`. A question can never unlock live, change
limits or widen authority: it only resumes the paused research thread with one of the listed
options.

## Data: migration `0025_team_question.sql`

```sql
CREATE TABLE desk.team_question (
    tenant_id uuid NOT NULL,
    run_id uuid NOT NULL,
    question_id text NOT NULL,          -- "q-" + 16 hex, made by the worker
    kind text NOT NULL CHECK (kind IN ('question','budget','off_top_strategy','override_objection','lesson')),
    question text NOT NULL,
    options jsonb NOT NULL,             -- array of 2..6 strings
    default_answer text NOT NULL,       -- one of options
    plan_digest text,
    asked_at timestamptz NOT NULL DEFAULT now(),
    deadline_at timestamptz NOT NULL,
    answer text,                        -- one of options once answered
    answered_by text CHECK (answered_by IN ('user','timeout')),
    answered_at timestamptz,
    PRIMARY KEY (tenant_id, run_id, question_id)
);
```
RLS by tenant like every private table (`desk.current_tenant()`), grants: `desk_api` SELECT, INSERT,
UPDATE; `desk_worker` none; `desk_research` none (it goes through `/internal/v1`). The
`research_job.kind` CHECK gains `'run.answer'`. Rows are answered exactly once
(`UPDATE ... WHERE answer IS NULL`).

## Internal API (`contracts/openapi/internal.v1.yaml`, service token)

`POST /internal/v1/runs/{run_id}/questions` — operationId `askTeamQuestion`
- body: `{ "question_id": str, "kind": str, "question": str, "options": [str], "default": str,
  "deadline_s": int (1..3600), "plan_digest"?: str }`
- 200: `{ "question_id": str, "status": "open" | "answered", "answer"?: str, "timed_out"?: bool,
  "deadline_at": RFC 3339 }`. Idempotent on `question_id`: a repeat returns the stored row.
- In the same transaction, on first insert, enqueue the timeout job:
  `research_job(kind='run.answer', dedupe_key='timeout:<question_id>',
  payload={"question_id":…, "timed_out": true}, next_attempt_at=deadline_at)`.
- 404 unknown run; 403 `LIVE_DISABLED` when the run's environment is not paper; 422 when `default`
  is not in `options` or options are not 2..6 non-empty strings.

## Public API (`contracts/openapi/desk-api.v1.yaml`)

`GET /v1/runs/{run_id}/questions` — operationId `listRunQuestions`, same read scope as the run.
- 200: `{ "items": [ { "question_id", "kind", "question", "options", "default", "asked_at",
  "deadline_at", "status": "open" | "answered", "answer": str | null,
  "answered_by": "user" | "timeout" | null } ] }`, oldest first.

`POST /v1/runs/{run_id}/questions/{question_id}/answer` — operationId `answerRunQuestion`, same
scope as approving a decision.
- body: `{ "answer": str }`
- 200: the question item. In the same transaction: set `answer`, `answered_by='user'`,
  `answered_at`, and release the question's waiting job (`UPDATE research_job SET
  next_attempt_at = now()` on `timeout:<question_id>`). No second job is enqueued: a run's research
  jobs are leased strictly in order, so a separate answer job would wait behind the timeout job
  until the deadline (found by the end-to-end test).
- 404 unknown run or question; 409 `ALREADY_ANSWERED` when answered or past `deadline_at`; 422
  when `answer` is not one of `options`.

The question's job, when the worker runs it (at the deadline, or early after an answer): the
worker repeats `askTeamQuestion` for the pending question (idempotent) to read the record, then
resumes the team with the stored answer, or with the timeout when nobody answered. The server
marks a row `answered_by='timeout'` lazily: an unanswered row past its deadline is reported as
`status: "answered"`, `answer: default`, `answered_by: "timeout"` (no write needed). Errors:
`LIVE_DISABLED` is HTTP 403 (as everywhere on the desk); an already answered question is HTTP 409
`CONFLICT` with a message starting `ALREADY_ANSWERED`.

## Worker

- `InternalApi.ask_team_question(tenant_id, run_id, question: dict) -> dict`.
- `dispatch.start_run`: when the team pauses, post the question and finish the job (the thread
  stays paused in its checkpoint). No default is applied by the worker any more.
- Job kind `run.answer`, payload `{"question_id", "timed_out": true}`: `dispatch.answer_run` reads
  the record from the desk and resumes the team with `{"answer"| "timed_out", "question_id"}`. A reply
  for a question that is not the pending one is a no-op (the runner already refuses it). If the
  team pauses again, the new question is posted the same way.
- `cli.py`: `run.answer` is handled by the team path only; with no team thread it is a no-op.

## UI

None in this change. The Ennead UI is "exact as is"; a question is answered through the API
(`deskctl` or any client). Surfacing it in the Agent Room needs a ruling on where it goes.
