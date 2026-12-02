-- 0025: team questions (docs/superpowers/specs/2026-12-01-team-questions.md).
--
-- The autonomous team pauses when code decides a person must answer. The worker stores the
-- question here through /internal/v1 (desk_api writes it for the service), a person answers
-- through /v1, and the answer resumes the paused research thread via a run.answer job. No answer
-- by the deadline applies the question's default (reported lazily; the worker resumes the team
-- from the timeout job). A question only resumes the thread with one of its listed options: it
-- never unlocks live, changes limits or widens authority. Paper runs only (checked in the API).
--
-- Rows are answered exactly once (UPDATE ... WHERE answer IS NULL). desk_api reads, inserts and
-- updates; desk_worker and desk_research have nothing.

CREATE TABLE IF NOT EXISTS desk.team_question (
    tenant_id uuid NOT NULL,
    run_id uuid NOT NULL,
    question_id text NOT NULL,          -- "q-" + 16 hex, made by the worker
    kind text NOT NULL CHECK (kind IN ('question','budget','off_top_strategy','override_objection','lesson')),
    question text NOT NULL,
    options jsonb NOT NULL CHECK (jsonb_typeof(options) = 'array'
                                  AND jsonb_array_length(options) BETWEEN 2 AND 6),
    default_answer text NOT NULL,       -- one of options
    plan_digest text,
    asked_at timestamptz NOT NULL DEFAULT now(),
    deadline_at timestamptz NOT NULL,
    answer text,                        -- one of options once answered
    answered_by text CHECK (answered_by IN ('user','timeout')),
    answered_at timestamptz,
    CHECK ((answer IS NULL) = (answered_by IS NULL) AND (answer IS NULL) = (answered_at IS NULL)),
    PRIMARY KEY (tenant_id, run_id, question_id),
    FOREIGN KEY (tenant_id, run_id) REFERENCES desk.workflow_run (tenant_id, run_id)
);

ALTER TABLE desk.team_question ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.team_question FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.team_question;
CREATE POLICY tenant_scope ON desk.team_question
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.team_question FROM PUBLIC;
REVOKE ALL ON desk.team_question FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT, UPDATE ON desk.team_question TO desk_api;

-- The answer / timeout job kind. desk_api already holds INSERT on desk.research_job (0008).
ALTER TABLE desk.research_job DROP CONSTRAINT IF EXISTS research_job_kind_check;
ALTER TABLE desk.research_job ADD CONSTRAINT research_job_kind_check
    CHECK (kind IN ('run.start','run.resume','run.watch','run.review','model.check','run.answer'));
