-- 0032: live readiness W0 (docs/superpowers/plans/2026-12-01-live-readiness-plan.md, design
-- docs/superpowers/specs/live/00-live-design.md M6).
--
-- desk.alert_outbox records what an operator must know now: unprotected live shares, an unknown
-- submission, an unreadable venue, an entry cancelled by the 30 s rule, a worker stopping with
-- live exposure. Rows only: the webhook or pager sender is deferred by design (no new egress
-- path); the doctor and the UI read them. An alert never changes a gate.
--
-- Append-only the way 0028 makes books append-only: the app roles hold INSERT and SELECT and never
-- UPDATE or DELETE. A correction or an acknowledgement is a new row. kind is a snake_case name set
-- by the writer (storage::alerts::kind); payload is a JSON object and never carries key material.

CREATE TABLE IF NOT EXISTS desk.alert_outbox (
    tenant_id uuid NOT NULL,
    alert_id uuid NOT NULL,
    account_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind ~ '^[a-z][a-z0-9_]{0,63}$'),
    severity text NOT NULL CHECK (severity IN ('info','warning','critical')),
    payload jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(payload) = 'object'),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, alert_id)
);
CREATE INDEX IF NOT EXISTS alert_outbox_recent ON desk.alert_outbox (tenant_id, account_id, created_at DESC);

ALTER TABLE desk.alert_outbox ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.alert_outbox FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.alert_outbox;
CREATE POLICY tenant_scope ON desk.alert_outbox
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.alert_outbox FROM PUBLIC;
REVOKE ALL ON desk.alert_outbox FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.alert_outbox TO desk_worker, desk_api;
