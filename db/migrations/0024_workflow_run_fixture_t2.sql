-- 0024: the Ennead_8 Target 2 fixture session can be run (A-data-contracts §5.4.1, rulings §21).
--
-- 0003 limits workflow_run.fixture to the two original sessions; earnings-session-t2 (strategy
-- event-continuation@5, Target 2 51.10) is a third fixture session. Additive: every existing row
-- still satisfies the widened CHECK. No RLS or grant change (the table keeps its policies).

ALTER TABLE desk.workflow_run DROP CONSTRAINT IF EXISTS workflow_run_fixture_check;
ALTER TABLE desk.workflow_run ADD CONSTRAINT workflow_run_fixture_check
    CHECK (fixture IN ('earnings-session','wide-spread-session','earnings-session-t2'));
