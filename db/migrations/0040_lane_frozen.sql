-- 0040: a run's lane never changes after insert (invariants review of 0037). An exploration run
-- relabelled 'standard' would count as paper proof (live-access step 2) and as calibration
-- evidence; this refuses that update for every role.
CREATE OR REPLACE FUNCTION desk.refuse_lane_change() RETURNS trigger
    LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.lane IS DISTINCT FROM OLD.lane THEN
        RAISE EXCEPTION 'workflow_run.lane is fixed at insert' USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION desk.refuse_lane_change() FROM PUBLIC;

DROP TRIGGER IF EXISTS workflow_run_lane_frozen ON desk.workflow_run;
CREATE TRIGGER workflow_run_lane_frozen BEFORE UPDATE OF lane ON desk.workflow_run
    FOR EACH ROW EXECUTE FUNCTION desk.refuse_lane_change();
