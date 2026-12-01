-- 0009: live access (task BE-LIVE). Live orders are gated, not banned.
--
-- A live account may take new risk only after a human completed the five live-access steps and
-- typed GO LIVE. The database enforces what it can see:
--   * desk.account: entry_enabled on a live row needs live_unlocked_at and no disabled reason
--     (row-local CHECK), and a trigger refuses to turn it on unless the account's live_access row
--     is unlocked, unrevoked, unexpired (at the transaction's now()), has valid limits and an
--     Alpaca live connection.
--   * Order intents for alpaca_live go to live accounts only, and alpaca_paper to paper only.
-- What the database cannot see: the operator flag DESK_LIVE_TRADING (per process), and the
-- passage of time after unlock (nothing fires at expiry, so entry_enabled can outlive the
-- authority). T1 and the account worker re-check both with the wall clock on every order. The
-- trigger reads the database clock (now()); the gate takes the application's wall clock as a
-- parameter.

ALTER TABLE desk.account ADD COLUMN IF NOT EXISTS live_unlocked_at timestamptz;

-- Replaces 0001's unnamed CHECK (read from pg_constraint as account_check).
ALTER TABLE desk.account DROP CONSTRAINT IF EXISTS account_check;
ALTER TABLE desk.account DROP CONSTRAINT IF EXISTS account_live_entry_check;
ALTER TABLE desk.account ADD CONSTRAINT account_live_entry_check CHECK (
    environment = 'paper'
    OR (entry_enabled = false AND live_disabled_reason IS NOT NULL)
    OR (entry_enabled = true AND live_disabled_reason IS NULL AND live_unlocked_at IS NOT NULL)
);

-- One row per live account: the state of its five steps.
CREATE TABLE IF NOT EXISTS desk.live_access (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL DEFAULT 'live' CHECK (environment = 'live'),
    -- Step 1.
    connection_id uuid,
    broker_saved_at timestamptz,
    -- Step 3.
    capital_usd numeric(24,8),
    planned_loss_usd numeric(24,8),
    stress_limit_usd numeric(24,8),
    daily_loss_usd numeric(24,8),
    limits_saved_at timestamptz,
    -- Step 4. Wall clock.
    authority text CHECK (authority IS NULL OR authority IN ('review','auto')),
    expiry_choice text CHECK (expiry_choice IS NULL OR expiry_choice IN ('session','7d','30d')),
    authority_expires_at timestamptz,
    -- Step 5.
    unlocked_at timestamptz,
    unlocked_by uuid,
    opening_cash_usd numeric(24,8) CHECK (opening_cash_usd IS NULL OR opening_cash_usd >= 0),
    revoked_at timestamptz,
    revoked_by uuid,
    revoke_reason text,
    revision int NOT NULL DEFAULT 1 CHECK (revision > 0),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, account_id),
    FOREIGN KEY (tenant_id, account_id, environment) REFERENCES desk.account,
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection,
    FOREIGN KEY (tenant_id, unlocked_by) REFERENCES desk.app_user,
    FOREIGN KEY (tenant_id, revoked_by) REFERENCES desk.app_user,
    CHECK (
        (capital_usd IS NULL AND planned_loss_usd IS NULL AND stress_limit_usd IS NULL
            AND daily_loss_usd IS NULL AND limits_saved_at IS NULL)
        OR (num_nulls(capital_usd, planned_loss_usd, stress_limit_usd, daily_loss_usd) = 0
            AND planned_loss_usd > 0 AND planned_loss_usd <= stress_limit_usd
            AND stress_limit_usd <= capital_usd AND planned_loss_usd <= daily_loss_usd
            AND capital_usd < 'Infinity'::numeric AND daily_loss_usd < 'Infinity'::numeric
            AND limits_saved_at IS NOT NULL)
    ),
    CHECK ((authority IS NULL) = (authority_expires_at IS NULL)
        AND (authority IS NULL) = (expiry_choice IS NULL)),
    CHECK ((unlocked_at IS NULL) = (unlocked_by IS NULL)),
    CHECK ((revoked_at IS NULL) = (revoked_by IS NULL)),
    -- An unlock needs every earlier step.
    CHECK (unlocked_at IS NULL OR (connection_id IS NOT NULL AND limits_saved_at IS NOT NULL
        AND authority IS NOT NULL))
);
ALTER TABLE desk.live_access ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.live_access FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.live_access;
CREATE POLICY tenant_scope ON desk.live_access
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

-- Append-only audit of every step, unlock, revoke and expiry.
CREATE TABLE IF NOT EXISTS desk.live_access_event (
    tenant_id uuid NOT NULL,
    event_id bigint GENERATED ALWAYS AS IDENTITY,
    account_id uuid NOT NULL,
    step text NOT NULL CHECK (step IN ('broker','limits','authority','unlock','revoke','relock','expire')),
    actor_user_id uuid,
    revision int NOT NULL,
    detail jsonb NOT NULL DEFAULT '{}'::jsonb,
    occurred_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (tenant_id, event_id),
    FOREIGN KEY (tenant_id, account_id) REFERENCES desk.live_access
);
ALTER TABLE desk.live_access_event ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.live_access_event FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.live_access_event;
CREATE POLICY tenant_scope ON desk.live_access_event
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

-- Only the API (human sessions) writes live access. The worker reads it; research gets nothing.
REVOKE ALL ON desk.live_access, desk.live_access_event FROM PUBLIC;
REVOKE ALL ON desk.live_access, desk.live_access_event FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT, UPDATE ON desk.live_access TO desk_api;
GRANT SELECT, INSERT ON desk.live_access_event TO desk_api;
GRANT SELECT ON desk.live_access, desk.live_access_event TO desk_worker;

-- Turning entry on for a live account: the unlock's preconditions, as far as the database can
-- see them. Runs as the caller, so row-level security scopes the lookup to its tenant.
CREATE OR REPLACE FUNCTION desk.live_entry_guard() RETURNS trigger
LANGUAGE plpgsql SET search_path = desk, pg_temp AS $$
BEGIN
    IF NEW.environment = 'live' AND NEW.entry_enabled
       AND (TG_OP = 'INSERT' OR NOT OLD.entry_enabled) THEN
        IF NOT EXISTS (
            SELECT 1 FROM desk.live_access l
              JOIN desk.broker_connection c
                ON c.tenant_id = l.tenant_id AND c.connection_id = l.connection_id
             WHERE l.tenant_id = NEW.tenant_id AND l.account_id = NEW.account_id
               AND l.unlocked_at IS NOT NULL AND l.revoked_at IS NULL
               AND l.limits_saved_at IS NOT NULL
               AND l.authority_expires_at > now()
               AND c.account_id = NEW.account_id AND c.environment = 'live'
               AND c.broker = 'alpaca' AND c.support_status <> 'withdrawn'
        ) THEN
            RAISE EXCEPTION 'live entry requires an unlocked live access'
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;
    RETURN NEW;
END $$;
DROP TRIGGER IF EXISTS account_live_entry_guard ON desk.account;
CREATE TRIGGER account_live_entry_guard
    BEFORE INSERT OR UPDATE OF entry_enabled ON desk.account
    FOR EACH ROW EXECUTE FUNCTION desk.live_entry_guard();

-- The Alpaca live venue.
ALTER TABLE desk.order_intent DROP CONSTRAINT IF EXISTS order_intent_gateway_check;
ALTER TABLE desk.order_intent ADD CONSTRAINT order_intent_gateway_check
    CHECK (gateway IN ('simulator','alpaca_paper','robinhood_mcp','alpaca_live'));
ALTER TABLE desk.order_intent DROP CONSTRAINT IF EXISTS order_intent_gateway_environment_check;
ALTER TABLE desk.order_intent ADD CONSTRAINT order_intent_gateway_environment_check
    CHECK ((gateway = 'alpaca_live') = (environment = 'live'));
ALTER TABLE desk.account_writer_lease DROP CONSTRAINT IF EXISTS account_writer_lease_gateway_check;
ALTER TABLE desk.account_writer_lease ADD CONSTRAINT account_writer_lease_gateway_check
    CHECK (gateway IS NULL OR gateway IN ('simulator','alpaca_paper','robinhood_mcp','alpaca_live'));
ALTER TABLE desk.execution DROP CONSTRAINT IF EXISTS execution_source_check;
ALTER TABLE desk.execution ADD CONSTRAINT execution_source_check
    CHECK (source IN ('simulation','alpaca_paper','robinhood_mcp','alpaca_live'));

-- Cross-tenant lookup for the account worker's Alpaca live binding, mirroring
-- desk.alpaca_paper_bindings(): ids and the venue reference only.
CREATE OR REPLACE FUNCTION desk.alpaca_live_bindings()
RETURNS TABLE (tenant_id uuid, account_id uuid, external_account_ref text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = desk, pg_temp AS $$
    SELECT c.tenant_id, c.account_id, c.external_account_ref FROM desk.broker_connection c
     WHERE c.broker = 'alpaca' AND c.environment = 'live' AND c.support_status <> 'withdrawn'
$$;
REVOKE ALL ON FUNCTION desk.alpaca_live_bindings() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION desk.alpaca_live_bindings() TO desk_worker;
