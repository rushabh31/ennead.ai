-- 0031: live readiness W0 (docs/superpowers/plans/2026-12-01-live-readiness-plan.md, design
-- docs/superpowers/specs/live/00-live-design.md M2).
--
-- desk.venue_health keeps a running count of failed reads of an account's venue, so an outage is
-- seen between reconcile passes and not only at lease time. One row per account. The account
-- worker writes it (storage::venue_health::{record_ok, record_failure}); desk-api reads it for the
-- health live block and the Go live broker step. last_error is a short reason only: never a key,
-- a header or a response body that could echo one.
--
-- The reconciliation_break kind CHECK (inline in frozen 0005, named reconciliation_break_kind_check)
-- gains the five live-readiness kinds: venue_unreadable (critical), unprotected_position
-- (critical, two-readings grace), live_baseline_drift (critical), foreign_holding (warning),
-- live_exposure_flag_off (warning). Severities are set by the writer, not by this CHECK. Every
-- existing kind stays. A break never unlocks live or widens a gate: each blocks entries only.

CREATE TABLE IF NOT EXISTS desk.venue_health (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    consecutive_failures integer NOT NULL DEFAULT 0 CHECK (consecutive_failures >= 0),
    last_ok_at timestamptz,
    last_error_at timestamptz,
    last_error text CHECK (last_error IS NULL OR length(last_error) <= 500),
    CHECK ((last_error IS NULL) = (last_error_at IS NULL)),
    PRIMARY KEY (tenant_id, account_id)
);

ALTER TABLE desk.venue_health ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.venue_health FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.venue_health;
CREATE POLICY tenant_scope ON desk.venue_health
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.venue_health FROM PUBLIC;
REVOKE ALL ON desk.venue_health FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT, UPDATE ON desk.venue_health TO desk_worker;
GRANT SELECT ON desk.venue_health TO desk_api;

ALTER TABLE desk.reconciliation_break DROP CONSTRAINT IF EXISTS reconciliation_break_kind_check;
ALTER TABLE desk.reconciliation_break ADD CONSTRAINT reconciliation_break_kind_check
    CHECK (kind IN ('conflicting_execution','unknown_submission','cash_mismatch','position_mismatch',
                    'external_activity','uncovered_quantity','writer_conflict','schema_drift',
                    'venue_unreadable','unprotected_position','live_baseline_drift','foreign_holding',
                    'live_exposure_flag_off'));
