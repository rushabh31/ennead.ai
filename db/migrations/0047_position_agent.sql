-- 0047: the paper position agent (Rust design §8A–8C; plan 2026-12-04 D2 b, P1).
-- desk.position_episode gains `position_generation`, bumped by a trigger whenever the held
-- quantity, the state, the pinned exit policy or the controller epoch changes (a fill, a raised
-- stop, a change of control). The agent's intent names the generation of the frame it decided on;
-- an older one is refused 409. Callers can never set the column: the trigger owns it.
-- desk.position_agent_intent: one append-only row per accepted agent exit intent (a queued sell or
-- a raised stop), keyed by the worker's idempotency key, so a repeat returns the same receipt.
-- Refusals store nothing. The episode foreign key names its own account and environment and the
-- environment CHECK keeps it paper: an intent can never name a live episode.
ALTER TABLE desk.position_episode ADD COLUMN IF NOT EXISTS position_generation bigint NOT NULL
    DEFAULT 0 CHECK (position_generation >= 0);

CREATE OR REPLACE FUNCTION desk.position_episode_generation() RETURNS trigger
LANGUAGE plpgsql SET search_path = desk, pg_temp AS $$
BEGIN
    NEW.position_generation := OLD.position_generation
        + CASE WHEN NEW.held_qty IS DISTINCT FROM OLD.held_qty
                 OR NEW.state IS DISTINCT FROM OLD.state
                 OR NEW.exit_policy IS DISTINCT FROM OLD.exit_policy
                 OR NEW.controller_epoch IS DISTINCT FROM OLD.controller_epoch
               THEN 1 ELSE 0 END;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION desk.position_episode_generation() FROM PUBLIC;

DROP TRIGGER IF EXISTS position_episode_generation ON desk.position_episode;
CREATE TRIGGER position_episode_generation
    BEFORE UPDATE ON desk.position_episode
    FOR EACH ROW EXECUTE FUNCTION desk.position_episode_generation();

CREATE TABLE IF NOT EXISTS desk.position_agent_intent (
    tenant_id uuid NOT NULL,
    idempotency_key text NOT NULL CHECK (length(idempotency_key) BETWEEN 1 AND 200),
    episode_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL CHECK (environment = 'paper'),
    policy_id text NOT NULL
        CHECK (policy_id IN ('exit-all/v1','trim/v1','tighten-to-breakeven/v1')),
    fraction_bp integer CHECK (fraction_bp IN (2500, 5000, 7500)),
    position_generation bigint NOT NULL CHECK (position_generation >= 0),
    request_hash text NOT NULL,
    status text NOT NULL CHECK (status IN ('Queued','StopRaised')),
    intent_id uuid,
    quantity bigint CHECK (quantity > 0),
    stop_from numeric(18,2),
    stop_to numeric(18,2),
    reason text NOT NULL CHECK (length(reason) BETWEEN 1 AND 200),
    requested_at timestamptz NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, idempotency_key),
    FOREIGN KEY (tenant_id, episode_id, account_id, environment)
        REFERENCES desk.position_episode (tenant_id, episode_id, account_id, environment),
    CHECK ((status = 'Queued') = (intent_id IS NOT NULL AND quantity IS NOT NULL)),
    CHECK ((status = 'StopRaised') = (stop_from IS NOT NULL AND stop_to IS NOT NULL AND stop_to > stop_from))
);
CREATE INDEX IF NOT EXISTS position_agent_intent_by_episode
    ON desk.position_agent_intent (tenant_id, episode_id, recorded_at);

ALTER TABLE desk.position_agent_intent ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.position_agent_intent FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.position_agent_intent;
CREATE POLICY tenant_scope ON desk.position_agent_intent
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.position_agent_intent FROM PUBLIC;
REVOKE ALL ON desk.position_agent_intent FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.position_agent_intent TO desk_api, desk_worker;
