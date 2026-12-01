-- 0014: where a run's prices, clock and evidence come from (task BE-MARKET).
--
-- 'fixture': a deterministic fixture session (synthetic symbols, simulated clock). Every run that
-- existed before this migration is one. 'market': real venue market data on the wall clock.
-- The live gate refuses a live entry unless the run is 'market'. Set once at run start and never
-- changed: a trigger refuses any update of the column.
ALTER TABLE desk.workflow_run
    ADD COLUMN IF NOT EXISTS run_source text NOT NULL DEFAULT 'fixture'
        CHECK (run_source IN ('fixture','market'));

CREATE OR REPLACE FUNCTION desk.workflow_run_source_frozen() RETURNS trigger
LANGUAGE plpgsql SET search_path = desk, pg_temp AS $$
BEGIN
    IF NEW.run_source IS DISTINCT FROM OLD.run_source THEN
        RAISE EXCEPTION 'workflow_run.run_source is set at run start and never changed'
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;

DROP TRIGGER IF EXISTS workflow_run_source_frozen ON desk.workflow_run;
CREATE TRIGGER workflow_run_source_frozen BEFORE UPDATE OF run_source ON desk.workflow_run
    FOR EACH ROW EXECUTE FUNCTION desk.workflow_run_source_frozen();
REVOKE ALL ON FUNCTION desk.workflow_run_source_frozen() FROM PUBLIC;
