-- 0015: Market runs (task BE-MARKET, Phase 3).
--
-- A Market run has no fixture: its prices, clock and evidence come from ingested venue data for
-- one real symbol on one connection, on the wall clock, over a full regular session.
--   * workflow_run.fixture is present exactly for fixture runs; market_symbol and
--     market_connection_id exactly for market runs.
--   * run_clock.bar: 0..23 for simulated (fixture) clocks, 0..389 for wall clocks (minutes since
--     the regular open, 09:30-16:00 ET).
--   * run_source = 'market' needs a wall clock (checked at commit, both tables), so a label alone
--     never makes a fixture-priced, simulated run a Market run.

ALTER TABLE desk.workflow_run ALTER COLUMN fixture DROP NOT NULL;
ALTER TABLE desk.workflow_run ADD COLUMN IF NOT EXISTS market_symbol text
    CHECK (market_symbol IS NULL OR market_symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$');
ALTER TABLE desk.workflow_run ADD COLUMN IF NOT EXISTS market_connection_id uuid;
ALTER TABLE desk.workflow_run DROP CONSTRAINT IF EXISTS workflow_run_source_inputs;
ALTER TABLE desk.workflow_run ADD CONSTRAINT workflow_run_source_inputs CHECK (
    (run_source = 'fixture' AND fixture IS NOT NULL
        AND market_symbol IS NULL AND market_connection_id IS NULL)
    OR (run_source = 'market' AND fixture IS NULL
        AND market_symbol IS NOT NULL AND market_connection_id IS NOT NULL)
);
ALTER TABLE desk.workflow_run DROP CONSTRAINT IF EXISTS workflow_run_market_connection_fk;
ALTER TABLE desk.workflow_run ADD CONSTRAINT workflow_run_market_connection_fk
    FOREIGN KEY (tenant_id, market_connection_id) REFERENCES desk.broker_connection;

ALTER TABLE desk.run_clock DROP CONSTRAINT IF EXISTS run_clock_bar_check;
ALTER TABLE desk.run_clock DROP CONSTRAINT IF EXISTS run_clock_bar_range;
ALTER TABLE desk.run_clock ADD CONSTRAINT run_clock_bar_range CHECK (
    bar >= 0 AND last_bar >= 0
    AND bar <= CASE WHEN clock_kind = 'wall' THEN 389 ELSE 23 END
    AND last_bar <= CASE WHEN clock_kind = 'wall' THEN 389 ELSE 23 END
);

-- run_source = 'market' needs a wall clock, checked at commit (the run row is inserted before
-- its clock).
CREATE OR REPLACE FUNCTION desk.market_run_needs_wall_clock() RETURNS trigger
LANGUAGE plpgsql SET search_path = desk, pg_temp AS $$
DECLARE r record;
BEGIN
    FOR r IN
        SELECT w.run_id, c.clock_kind
          FROM desk.workflow_run w
          LEFT JOIN desk.run_clock c ON c.tenant_id = w.tenant_id AND c.run_id = w.run_id
         WHERE w.tenant_id = NEW.tenant_id AND w.run_id = NEW.run_id
           AND w.run_source = 'market'
    LOOP
        IF r.clock_kind IS DISTINCT FROM 'wall' THEN
            RAISE EXCEPTION 'market run % needs a wall clock', r.run_id
                USING ERRCODE = 'check_violation';
        END IF;
    END LOOP;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION desk.market_run_needs_wall_clock() FROM PUBLIC;

DROP TRIGGER IF EXISTS workflow_run_market_wall_clock ON desk.workflow_run;
CREATE CONSTRAINT TRIGGER workflow_run_market_wall_clock
    AFTER INSERT OR UPDATE ON desk.workflow_run
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION desk.market_run_needs_wall_clock();
DROP TRIGGER IF EXISTS run_clock_market_wall_clock ON desk.run_clock;
CREATE CONSTRAINT TRIGGER run_clock_market_wall_clock
    AFTER INSERT OR UPDATE ON desk.run_clock
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION desk.market_run_needs_wall_clock();

-- Tape events of a Market run carry the minute of the regular session (0..389).
ALTER TABLE desk.trace_event DROP CONSTRAINT IF EXISTS trace_event_display_bar_check;
ALTER TABLE desk.trace_event DROP CONSTRAINT IF EXISTS trace_event_display_bar_range;
ALTER TABLE desk.trace_event ADD CONSTRAINT trace_event_display_bar_range
    CHECK (display_bar BETWEEN 0 AND 389);

-- Data step: workspace owners seeded before live access existed get the `live:unlock` scope
-- (new seeds get it from OWNER_SCOPES). Owners only; idempotent.
UPDATE desk.membership
   SET scopes = array_append(scopes, 'live:unlock')
 WHERE role = 'owner' AND NOT ('live:unlock' = ANY (scopes));
