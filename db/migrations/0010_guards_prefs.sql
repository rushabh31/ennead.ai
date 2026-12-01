-- 0010: automatic guards per account, the workspace theme and the live activity kinds
-- (task BE-GUARDS).

-- One row per account that changed a guard; no row means every guard is on. Readers treat a
-- missing row, and any read they cannot complete, as all guards on.
CREATE TABLE IF NOT EXISTS desk.account_guard (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    daily_loss boolean NOT NULL DEFAULT true,
    stale_data boolean NOT NULL DEFAULT true,
    agent_timeout boolean NOT NULL DEFAULT true,
    uncovered boolean NOT NULL DEFAULT true,
    authority_expiry boolean NOT NULL DEFAULT true,
    updated_at timestamptz NOT NULL DEFAULT now(),
    updated_by uuid,
    PRIMARY KEY (tenant_id, account_id),
    FOREIGN KEY (tenant_id, account_id, environment) REFERENCES desk.account,
    FOREIGN KEY (tenant_id, updated_by) REFERENCES desk.app_user,
    -- Switching these off would widen live authority.
    CONSTRAINT account_guard_live_locked
        CHECK (environment = 'paper' OR (stale_data AND uncovered AND authority_expiry))
);
ALTER TABLE desk.account_guard ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.account_guard FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.account_guard;
CREATE POLICY tenant_scope ON desk.account_guard
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());
REVOKE ALL ON desk.account_guard FROM desk_api, desk_worker, desk_research;
-- desk_api: GET/PUT /v1/accounts/{accountId}/guards. desk_worker: reads only (supervisor, T1 for
-- mandate-authorised entries, the research deadline). desk_research: nothing.
GRANT SELECT, INSERT, UPDATE ON desk.account_guard TO desk_api;
GRANT SELECT ON desk.account_guard TO desk_worker;

-- Workspace theme (Settings).
ALTER TABLE desk.workspace_preferences
    ADD COLUMN IF NOT EXISTS theme text NOT NULL DEFAULT 'light';
ALTER TABLE desk.workspace_preferences DROP CONSTRAINT IF EXISTS workspace_preferences_theme_check;
ALTER TABLE desk.workspace_preferences ADD CONSTRAINT workspace_preferences_theme_check
    CHECK (theme IN ('light','dark'));

-- Activity kinds 'Live' and 'Live trace'. Replaces 0001's inline CHECK (named activity_kind_check,
-- read from pg_constraint).
ALTER TABLE desk.activity DROP CONSTRAINT IF EXISTS activity_kind_check;
ALTER TABLE desk.activity ADD CONSTRAINT activity_kind_check
    CHECK (kind IN ('Workspace','Research','Execution','Paper trace','Risk','Harness','Provider',
                    'Broker','Live','Live trace'));
