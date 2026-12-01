-- Reserved for the 2026-11-30 fix wave; v2 starts at 0009.

-- Least privilege: market snapshots, feature windows and the tenant row are immutable for app roles.
-- Tenants are seeded by the migrator. desk_api and desk_worker still insert snapshots; desk_worker
-- keeps INSERT on feature_window and tenant.
REVOKE UPDATE ON desk.snapshot, desk.feature_window, desk.tenant FROM desk_api, desk_worker;
REVOKE INSERT ON desk.feature_window, desk.tenant FROM desk_api, desk_worker;

-- desk.research_job: desk_api and desk_worker keep SELECT and INSERT (run.start in research.rs,
-- run.resume in decisions.rs, run.watch / run.review in positions.rs, model.check from desk_api).
-- Their only UPDATE is next_attempt_at, used by these statements in positions.rs:
--   UPDATE desk.research_job SET next_attempt_at = now()      ... (release_watch)
--   UPDATE desk.research_job SET next_attempt_at = 'infinity' ... (park run.watch until review)
-- Leasing and completion belong to desk_research, whose grant is unchanged.
REVOKE UPDATE ON desk.research_job FROM desk_api, desk_worker;
GRANT UPDATE (next_attempt_at) ON desk.research_job TO desk_api, desk_worker;

ALTER TABLE desk.research_job DROP CONSTRAINT IF EXISTS research_job_kind_check;
ALTER TABLE desk.research_job ADD CONSTRAINT research_job_kind_check
    CHECK (kind IN ('run.start','run.resume','run.watch','run.review','model.check'));

ALTER TABLE desk.model_provider
    ADD COLUMN IF NOT EXISTS disabled_at timestamptz,
    ADD COLUMN IF NOT EXISTS disabled_reason text;

ALTER TABLE desk.account_writer_lease ADD COLUMN IF NOT EXISTS gateway text
    CHECK (gateway IS NULL OR gateway IN ('simulator','alpaca_paper','robinhood_mcp'));

ALTER TABLE desk.reconciliation_break ADD COLUMN IF NOT EXISTS resolved_by uuid;

-- Provider probes and metered draft tests run by the research worker; desk_api stores the result.
CREATE TABLE IF NOT EXISTS desk.model_check (
    tenant_id uuid NOT NULL,
    check_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('provider_probe','profile_test')),
    provider_id uuid NOT NULL,
    profile_id uuid,
    draft_digest text,
    status text NOT NULL DEFAULT 'queued' CHECK (status IN ('queued','passed','failed')),
    spend_limit_usd numeric(24,8) NOT NULL DEFAULT 0,
    cost_usd numeric(24,8) NOT NULL DEFAULT 0,
    detail jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    PRIMARY KEY (tenant_id, check_id)
);
ALTER TABLE desk.model_check ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.model_check FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.model_check;
CREATE POLICY tenant_scope ON desk.model_check
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());
GRANT SELECT, INSERT, UPDATE ON desk.model_check TO desk_api;

-- Current loss-breaker state per mandate. State, not an append-only log. A set *latched_at stays
-- until an authorised reset clears it; reset_at and reset_by record the last reset.
CREATE TABLE IF NOT EXISTS desk.mandate_risk_state (
    tenant_id uuid NOT NULL,
    mandate_id uuid NOT NULL,
    latched_at timestamptz,
    latch_reason text,
    drawdown_latched_at timestamptz,
    high_water_mark numeric(24,8) NOT NULL DEFAULT 0,
    consecutive_losses int NOT NULL DEFAULT 0,
    cooldown_latched_at timestamptz,
    reset_at timestamptz,
    reset_by uuid,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, mandate_id)
);
ALTER TABLE desk.mandate_risk_state ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.mandate_risk_state FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.mandate_risk_state;
CREATE POLICY tenant_scope ON desk.mandate_risk_state
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());
GRANT SELECT, INSERT, UPDATE ON desk.mandate_risk_state TO desk_api, desk_worker;

-- Cross-tenant lookup for the account worker's Alpaca paper binding: ids and the venue reference
-- only. Owner-defined, so it relies on the migration owner bypassing RLS, like
-- desk.tenants_with_pending_work().
CREATE OR REPLACE FUNCTION desk.alpaca_paper_bindings()
RETURNS TABLE (tenant_id uuid, account_id uuid, external_account_ref text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = desk, pg_temp AS $$
    SELECT c.tenant_id, c.account_id, c.external_account_ref FROM desk.broker_connection c
     WHERE c.broker = 'alpaca' AND c.environment = 'paper' AND c.support_status <> 'withdrawn'
$$;
REVOKE ALL ON FUNCTION desk.alpaca_paper_bindings() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION desk.alpaca_paper_bindings() TO desk_worker;
