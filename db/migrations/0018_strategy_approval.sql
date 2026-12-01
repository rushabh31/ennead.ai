-- 0018: human approval of a strategy version for live entries (fix round 1, task FIX-APPROVE).
--
-- R3-6 refuses a live entry unless its strategy version is approved and reviewed. Strategy
-- versions are global reference data loaded from manifests, read-only to the app roles, so a
-- person records the approval here instead: an append-only, tenant-scoped event log. A live entry
-- is allowed when the manifest itself is approved and reviewed, or when this tenant's latest event
-- for the version is 'approve' and its recorded digest equals the version's current
-- content_digest (a changed manifest voids the approval). Approval alone never unlocks live and
-- never sends an order: every other live condition still applies.
--
-- Only desk_api inserts (a signed-in person through /v1, never the service token); desk_worker
-- reads; desk_research has nothing. Nobody updates or deletes.

CREATE TABLE IF NOT EXISTS desk.strategy_approval (
    tenant_id uuid NOT NULL REFERENCES desk.tenant,
    seq bigint GENERATED ALWAYS AS IDENTITY,
    approval_id uuid NOT NULL DEFAULT gen_random_uuid(),
    strategy_version_id text NOT NULL REFERENCES desk.strategy_version,
    manifest_digest text NOT NULL CHECK (manifest_digest LIKE 'sha256:%'),
    action text NOT NULL CHECK (action IN ('approve', 'withdraw')),
    actor_user_id uuid NOT NULL,
    note text CHECK (note IS NULL OR length(note) <= 500),
    occurred_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, seq),
    UNIQUE (approval_id),
    FOREIGN KEY (tenant_id, actor_user_id) REFERENCES desk.app_user (tenant_id, user_id)
);

CREATE INDEX IF NOT EXISTS strategy_approval_latest
    ON desk.strategy_approval (tenant_id, strategy_version_id, seq DESC);

ALTER TABLE desk.strategy_approval ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.strategy_approval FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.strategy_approval;
CREATE POLICY tenant_scope ON desk.strategy_approval
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.strategy_approval FROM PUBLIC;
REVOKE ALL ON desk.strategy_approval FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.strategy_approval TO desk_api;
GRANT SELECT ON desk.strategy_approval TO desk_worker;
