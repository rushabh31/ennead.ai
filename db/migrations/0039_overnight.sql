-- 0039: overnight execution on paper (docs/superpowers/specs/2026-12-03-overnight-paper-design.md,
-- slice N-P0; owner decisions ON-1..ON-5 taken as recommended, 2026-12-03).
--
-- Paper only. "Overnight" is carried by the run (workflow_run.hold_overnight, set when a run pins a
-- version whose manifest has session_rules.hold_overnight) and stamped on every order intent of that
-- run (BEFORE INSERT trigger, so no writer has to name it and reserve_entry stays unchanged). Both
-- columns carry a CHECK that refuses live: one of the four lock points; the others are the T1 gate
-- OVERNIGHT_NOT_PAPER, the API 403 and the worker's send-time refusal. Either flag may be set (the
-- run's when its proposal pins an overnight version), never cleared.
--
-- desk.run_session: one append-only row per regular session a held overnight run lives through.
-- Row 0 is the entry session; sessions held = rows - 1, recorded, never recomputed. A second session
-- needs a paper overnight run. The environment is stamped from the run, never taken from the writer.
--
-- desk.corporate_action / desk.corporate_action_read: the venue's corporate-action announcements
-- and, per symbol and New York date, the fact that the source was read (a clean read stores a read
-- row and no action row; a refused or empty read stores nothing, so the gate fails closed). The
-- Alpaca corporate-actions path and its coverage were never exercised against the real service.
-- Append-only: nobody holds UPDATE or DELETE.

ALTER TABLE desk.workflow_run ADD COLUMN IF NOT EXISTS hold_overnight boolean NOT NULL DEFAULT false;
ALTER TABLE desk.workflow_run DROP CONSTRAINT IF EXISTS workflow_run_overnight_paper;
ALTER TABLE desk.workflow_run ADD CONSTRAINT workflow_run_overnight_paper
    CHECK (NOT hold_overnight OR environment = 'paper');

ALTER TABLE desk.order_intent ADD COLUMN IF NOT EXISTS hold_overnight boolean NOT NULL DEFAULT false;
ALTER TABLE desk.order_intent DROP CONSTRAINT IF EXISTS order_intent_overnight_paper;
ALTER TABLE desk.order_intent ADD CONSTRAINT order_intent_overnight_paper
    CHECK (NOT hold_overnight OR environment = 'paper');

-- The run's flag, stamped on insert (a writer may set it, never clear it). Invoker rights: RLS
-- scopes the read to the row's tenant.
CREATE OR REPLACE FUNCTION desk.stamp_run_hold_overnight() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.run_id IS NOT NULL THEN
        NEW.hold_overnight := NEW.hold_overnight OR COALESCE(
            (SELECT r.hold_overnight FROM desk.workflow_run r
              WHERE r.tenant_id = NEW.tenant_id AND r.run_id = NEW.run_id),
            false);
    END IF;
    RETURN NEW;
END $$;

DROP TRIGGER IF EXISTS order_intent_hold_overnight ON desk.order_intent;
CREATE TRIGGER order_intent_hold_overnight BEFORE INSERT ON desk.order_intent
    FOR EACH ROW EXECUTE FUNCTION desk.stamp_run_hold_overnight();

CREATE OR REPLACE FUNCTION desk.hold_overnight_frozen() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.hold_overnight AND NOT NEW.hold_overnight THEN
        RAISE EXCEPTION 'hold_overnight is never cleared' USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION desk.hold_overnight_frozen() FROM PUBLIC;

DROP TRIGGER IF EXISTS workflow_run_hold_overnight_frozen ON desk.workflow_run;
CREATE TRIGGER workflow_run_hold_overnight_frozen BEFORE UPDATE OF hold_overnight ON desk.workflow_run
    FOR EACH ROW EXECUTE FUNCTION desk.hold_overnight_frozen();
DROP TRIGGER IF EXISTS order_intent_hold_overnight_frozen ON desk.order_intent;
CREATE TRIGGER order_intent_hold_overnight_frozen BEFORE UPDATE OF hold_overnight ON desk.order_intent
    FOR EACH ROW EXECUTE FUNCTION desk.hold_overnight_frozen();

CREATE TABLE IF NOT EXISTS desk.run_session (
    tenant_id uuid NOT NULL,
    run_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    session_no integer NOT NULL CHECK (session_no >= 0),
    session_date date NOT NULL,                 -- New York
    session_start timestamptz NOT NULL,         -- the regular open
    last_bar integer NOT NULL CHECK (last_bar BETWEEN 0 AND 389),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, run_id, session_no),
    UNIQUE (tenant_id, run_id, session_date),
    FOREIGN KEY (tenant_id, run_id) REFERENCES desk.workflow_run,
    CONSTRAINT run_session_overnight_paper CHECK (session_no = 0 OR environment = 'paper')
);

-- Environment from the run; a second session only for an overnight run.
CREATE OR REPLACE FUNCTION desk.stamp_run_session() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE r record;
BEGIN
    SELECT w.environment, w.hold_overnight INTO r FROM desk.workflow_run w
     WHERE w.tenant_id = NEW.tenant_id AND w.run_id = NEW.run_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'run % not found', NEW.run_id USING ERRCODE = 'foreign_key_violation';
    END IF;
    NEW.environment := r.environment;
    IF NEW.session_no > 0 AND NOT r.hold_overnight THEN
        RAISE EXCEPTION 'run % does not hold overnight', NEW.run_id USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;

DROP TRIGGER IF EXISTS run_session_stamp ON desk.run_session;
CREATE TRIGGER run_session_stamp BEFORE INSERT ON desk.run_session
    FOR EACH ROW EXECUTE FUNCTION desk.stamp_run_session();

CREATE TABLE IF NOT EXISTS desk.corporate_action (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    kind text NOT NULL CHECK (kind IN ('split','reverse_split','spin_off','merger','cash_dividend')),
    ex_date date NOT NULL,
    read_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, connection_id, symbol, kind, ex_date),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection
);

CREATE TABLE IF NOT EXISTS desk.corporate_action_read (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    read_on date NOT NULL,                      -- New York date of the read
    read_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, connection_id, symbol, read_on),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection
);

DO $$
DECLARE rel text;
BEGIN
    FOREACH rel IN ARRAY ARRAY['run_session','corporate_action','corporate_action_read'] LOOP
        EXECUTE format('ALTER TABLE desk.%I ENABLE ROW LEVEL SECURITY', rel);
        EXECUTE format('ALTER TABLE desk.%I FORCE ROW LEVEL SECURITY', rel);
        EXECUTE format('DROP POLICY IF EXISTS tenant_scope ON desk.%I', rel);
        EXECUTE format('CREATE POLICY tenant_scope ON desk.%I
            USING (tenant_id = desk.current_tenant())
            WITH CHECK (tenant_id = desk.current_tenant())', rel);
        EXECUTE format('REVOKE ALL ON desk.%I FROM PUBLIC', rel);
        EXECUTE format('REVOKE ALL ON desk.%I FROM desk_api, desk_worker, desk_research', rel);
        EXECUTE format('GRANT SELECT, INSERT ON desk.%I TO desk_worker', rel);
        EXECUTE format('GRANT SELECT ON desk.%I TO desk_api', rel);
    END LOOP;
END $$;
