-- 0046: operator position commands, paper only (Rust design §16C, 16D, 16F, 16G; plan 2026-12-04
-- W0/S4). desk.position_command: one append-only row per accepted or refused command; the
-- environment CHECK keeps it paper (live episodes are 403 LIVE_DISABLED at the API, decision D4).
-- `requested_qty` / `requested_percent_bp` are the user's request (NULL when the action has none);
-- `accepted_start_qty` is the held quantity the command was accepted against and
-- `desired_residual_qty` what should remain once it completes (NULL for a refused command).
-- desk.position_command_event: append-only status rows per command. desk.position_episode gains
-- the controller (agent | human) and an epoch bumped by TakeControl / ResumeAuto, so a command or
-- agent exit issued under an older epoch is stale. Commands only ever reduce a position.
-- The command's foreign key names the episode's own account and environment, so the paper CHECK
-- below also holds for the episode: a command can never name a live episode.
ALTER TABLE desk.position_episode DROP CONSTRAINT IF EXISTS position_episode_book_key;
ALTER TABLE desk.position_episode ADD CONSTRAINT position_episode_book_key
    UNIQUE (tenant_id, episode_id, account_id, environment);

CREATE TABLE IF NOT EXISTS desk.position_command (
    tenant_id uuid NOT NULL,
    command_id uuid NOT NULL,
    episode_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL CHECK (environment = 'paper'),
    action text NOT NULL
        CHECK (action IN ('TakeProfitQty','TakeProfitPercent','CloseAll','TakeControl','ResumeAuto')),
    requested_qty bigint CHECK (requested_qty > 0),
    requested_percent_bp integer CHECK (requested_percent_bp BETWEEN 1 AND 10000),
    accepted_start_qty bigint CHECK (accepted_start_qty >= 0),
    desired_residual_qty bigint CHECK (desired_residual_qty >= 0),
    remainder_owner text NOT NULL CHECK (remainder_owner IN ('agent','human')),
    actor_user_id uuid NOT NULL,
    clicked_at timestamptz NOT NULL,
    accepted_at timestamptz,
    request_hash text NOT NULL,
    idempotency_key text NOT NULL,
    controller_epoch integer NOT NULL CHECK (controller_epoch >= 0),
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, command_id),
    UNIQUE (tenant_id, idempotency_key),
    FOREIGN KEY (tenant_id, episode_id, account_id, environment)
        REFERENCES desk.position_episode (tenant_id, episode_id, account_id, environment),
    FOREIGN KEY (tenant_id, account_id, environment) REFERENCES desk.account,
    CHECK (desired_residual_qty <= accepted_start_qty)
);
CREATE INDEX IF NOT EXISTS position_command_by_episode
    ON desk.position_command (tenant_id, episode_id, recorded_at DESC);

CREATE TABLE IF NOT EXISTS desk.position_command_event (
    tenant_id uuid NOT NULL,
    command_id uuid NOT NULL,
    seq integer NOT NULL CHECK (seq > 0),
    status text NOT NULL
        CHECK (status IN ('Accepted','Working','PartFilled','Completed','Expired','AlreadyFlat',
                          'Rejected','Reconciling')),
    detail jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(detail) = 'object'),
    at timestamptz NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, command_id, seq),
    FOREIGN KEY (tenant_id, command_id) REFERENCES desk.position_command
);

ALTER TABLE desk.position_episode ADD COLUMN IF NOT EXISTS controller text NOT NULL DEFAULT 'agent'
    CHECK (controller IN ('agent','human'));
ALTER TABLE desk.position_episode ADD COLUMN IF NOT EXISTS controller_epoch integer NOT NULL DEFAULT 0
    CHECK (controller_epoch >= 0);

ALTER TABLE desk.position_command ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.position_command FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.position_command;
CREATE POLICY tenant_scope ON desk.position_command
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());
ALTER TABLE desk.position_command_event ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.position_command_event FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.position_command_event;
CREATE POLICY tenant_scope ON desk.position_command_event
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.position_command, desk.position_command_event FROM PUBLIC;
REVOKE ALL ON desk.position_command, desk.position_command_event
    FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.position_command, desk.position_command_event TO desk_api, desk_worker;
