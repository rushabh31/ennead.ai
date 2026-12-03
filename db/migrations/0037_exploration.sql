-- 0037: the paper-only exploration lane (docs/superpowers/specs/2026-12-03-finding-edge-design.md, 7;
-- owner decision X-1, 2026-12-03).
--
-- desk.mandate.exploration: a person switched this paper mandate to exploration with a typed
-- confirmation. The scan may then start a run for the best-ranked eligible pair without model
-- support; the entry still comes from the strategy's deterministic signal. Limits are enforced in
-- Rust at T1 (paper only, one open position, one entry a day, notional <= 200.00, 20 entries in
-- total, then the lane turns itself off).
--
-- lane: 'standard' | 'exploration' on runs, order intents and receipt revisions. An order intent
-- and a receipt revision take the lane of their run (BEFORE INSERT triggers), so no writer has to
-- name it. Exploration rows never count as evidence (calibration paper record, live-access step 2).
--
-- Never live: a live mandate, run, order intent or receipt can never carry exploration (the DB
-- CHECK is one of the four lock points; the others are the T1 gate EXPLORATION_NOT_PAPER, the
-- API 403 and the worker's send-time refusal).

ALTER TABLE desk.mandate ADD COLUMN IF NOT EXISTS exploration boolean NOT NULL DEFAULT false;
ALTER TABLE desk.mandate ADD COLUMN IF NOT EXISTS exploration_changed_by uuid;
ALTER TABLE desk.mandate ADD COLUMN IF NOT EXISTS exploration_changed_at timestamptz;
ALTER TABLE desk.mandate DROP CONSTRAINT IF EXISTS mandate_exploration_paper;
ALTER TABLE desk.mandate ADD CONSTRAINT mandate_exploration_paper
    CHECK (NOT exploration OR environment = 'paper');

ALTER TABLE desk.workflow_run ADD COLUMN IF NOT EXISTS lane text NOT NULL DEFAULT 'standard'
    CHECK (lane IN ('standard','exploration'));
ALTER TABLE desk.workflow_run DROP CONSTRAINT IF EXISTS workflow_run_exploration_paper;
ALTER TABLE desk.workflow_run ADD CONSTRAINT workflow_run_exploration_paper
    CHECK (lane = 'standard' OR environment = 'paper');

ALTER TABLE desk.order_intent ADD COLUMN IF NOT EXISTS lane text NOT NULL DEFAULT 'standard'
    CHECK (lane IN ('standard','exploration'));
ALTER TABLE desk.order_intent DROP CONSTRAINT IF EXISTS order_intent_exploration_paper;
ALTER TABLE desk.order_intent ADD CONSTRAINT order_intent_exploration_paper
    CHECK (lane = 'standard' OR environment = 'paper');

ALTER TABLE desk.receipt_revision ADD COLUMN IF NOT EXISTS lane text NOT NULL DEFAULT 'standard'
    CHECK (lane IN ('standard','exploration'));

-- The run's lane, stamped on insert. Invoker rights: RLS scopes the read to the row's tenant.
CREATE OR REPLACE FUNCTION desk.stamp_run_lane() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.run_id IS NOT NULL THEN
        NEW.lane := COALESCE(
            (SELECT r.lane FROM desk.workflow_run r
              WHERE r.tenant_id = NEW.tenant_id AND r.run_id = NEW.run_id),
            'standard');
    ELSE
        NEW.lane := 'standard';
    END IF;
    RETURN NEW;
END $$;

DROP TRIGGER IF EXISTS order_intent_lane ON desk.order_intent;
CREATE TRIGGER order_intent_lane BEFORE INSERT ON desk.order_intent
    FOR EACH ROW EXECUTE FUNCTION desk.stamp_run_lane();

DROP TRIGGER IF EXISTS receipt_revision_lane ON desk.receipt_revision;
CREATE TRIGGER receipt_revision_lane BEFORE INSERT ON desk.receipt_revision
    FOR EACH ROW EXECUTE FUNCTION desk.stamp_run_lane();
