-- 0017: live gate hardening (fix round 1, task FIX-GATE). Only ever narrows what a role may do.
--
-- R4-7  The daily-loss guard is locked on in the live book (it enforces the live daily ceiling of
--       live-access step 3), like stale data, uncovered shares and authority expiry.
-- R4-10 account_guard.environment can no longer be rewritten (the live lock keys on it), and must
--       name the live book whenever the account id is a live account.
-- R4-10 A published, superseded or revoked model profile revision never goes back to draft (which
--       would make it deletable under 0011's draft_delete_only policy).
-- R1-8  desk_worker loses INSERT/UPDATE on desk.membership (scopes) and on desk.broker_connection
--       (it may touch config and updated_at only): routing, environment, venue account and
--       credentials of a connection are written by the API alone.
-- R1-8  A new alpaca_live entry intent needs an unlocked, unrevoked, unexpired live access and an
--       entry-enabled live account (database clock), whoever inserts it. Exit, protective and
--       flatten intents are never held back.

-- R4-7: switch the guard back on in any live row first, so the replacement CHECK validates.
UPDATE desk.account_guard SET daily_loss = true, updated_at = now()
 WHERE environment = 'live' AND NOT daily_loss;
ALTER TABLE desk.account_guard DROP CONSTRAINT IF EXISTS account_guard_live_locked;
ALTER TABLE desk.account_guard ADD CONSTRAINT account_guard_live_locked
    CHECK (environment = 'paper' OR (daily_loss AND stale_data AND uncovered AND authority_expiry))
    NOT VALID;
ALTER TABLE desk.account_guard VALIDATE CONSTRAINT account_guard_live_locked;

-- R4-10: desk_api updates the switches only, never the environment or the key.
REVOKE UPDATE ON desk.account_guard FROM desk_api;
GRANT UPDATE (daily_loss, stale_data, agent_timeout, uncovered, authority_expiry, updated_at,
              updated_by)
    ON desk.account_guard TO desk_api;

CREATE OR REPLACE FUNCTION desk.account_guard_environment() RETURNS trigger
LANGUAGE plpgsql SET search_path = desk, pg_temp AS $$
BEGIN
    IF TG_OP = 'UPDATE' AND NEW.environment IS DISTINCT FROM OLD.environment THEN
        RAISE EXCEPTION 'account_guard.environment is fixed'
            USING ERRCODE = 'check_violation';
    END IF;
    IF NEW.environment <> 'live' AND EXISTS (
        SELECT 1 FROM desk.account a
         WHERE a.tenant_id = NEW.tenant_id AND a.account_id = NEW.account_id
           AND a.environment = 'live') THEN
        RAISE EXCEPTION 'the guards of a live account are live guards'
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION desk.account_guard_environment() FROM PUBLIC;
DROP TRIGGER IF EXISTS account_guard_environment ON desk.account_guard;
CREATE TRIGGER account_guard_environment
    BEFORE INSERT OR UPDATE ON desk.account_guard
    FOR EACH ROW EXECUTE FUNCTION desk.account_guard_environment();

-- R4-10: no way back to draft.
CREATE OR REPLACE FUNCTION desk.model_profile_no_redraft() RETURNS trigger
LANGUAGE plpgsql SET search_path = desk, pg_temp AS $$
BEGIN
    IF OLD.status <> 'draft' AND NEW.status = 'draft' THEN
        RAISE EXCEPTION 'a % model profile revision never becomes a draft again', OLD.status
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION desk.model_profile_no_redraft() FROM PUBLIC;
DROP TRIGGER IF EXISTS model_profile_no_redraft ON desk.model_profile_version;
CREATE TRIGGER model_profile_no_redraft
    BEFORE UPDATE OF status ON desk.model_profile_version
    FOR EACH ROW EXECUTE FUNCTION desk.model_profile_no_redraft();

-- R1-8: narrower worker grants.
REVOKE INSERT, UPDATE ON desk.membership FROM desk_worker;
REVOKE INSERT, UPDATE ON desk.broker_connection FROM desk_worker;
GRANT UPDATE (config, updated_at) ON desk.broker_connection TO desk_worker;

-- R1-8: a live entry intent only while live access is unlocked. Runs as the caller, so row-level
-- security scopes the lookup to its tenant (desk_api and desk_worker read live_access).
CREATE OR REPLACE FUNCTION desk.live_entry_intent_guard() RETURNS trigger
LANGUAGE plpgsql SET search_path = desk, pg_temp AS $$
BEGIN
    IF NEW.gateway = 'alpaca_live' AND NEW.kind = 'entry'
       AND (TG_OP = 'INSERT' OR OLD.gateway IS DISTINCT FROM NEW.gateway
            OR OLD.kind IS DISTINCT FROM NEW.kind) THEN
        IF NOT EXISTS (
            SELECT 1 FROM desk.live_access l
              JOIN desk.account a
                ON a.tenant_id = l.tenant_id AND a.account_id = l.account_id
               AND a.environment = 'live'
             WHERE l.tenant_id = NEW.tenant_id AND l.account_id = NEW.account_id
               AND l.unlocked_at IS NOT NULL AND l.revoked_at IS NULL
               AND l.authority_expires_at > now() AND a.entry_enabled
        ) THEN
            RAISE EXCEPTION 'a live entry intent requires an unlocked live access'
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION desk.live_entry_intent_guard() FROM PUBLIC;
DROP TRIGGER IF EXISTS order_intent_live_entry_guard ON desk.order_intent;
CREATE TRIGGER order_intent_live_entry_guard
    BEFORE INSERT OR UPDATE OF gateway, kind ON desk.order_intent
    FOR EACH ROW EXECUTE FUNCTION desk.live_entry_intent_guard();
