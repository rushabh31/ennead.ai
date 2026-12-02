-- 0033: live readiness W0 (docs/superpowers/plans/2026-12-01-live-readiness-plan.md, design
-- docs/superpowers/specs/live/00-live-design.md M3).
--
-- desk.live_baseline is what the live venue account held at GO LIVE: its cash and every position,
-- including holdings outside the desk's instruments. desk-api writes one row inside the unlock
-- transaction, from the broker reading taken just before (a replay of the same unlock writes
-- none); reconcile compares against the newest row (breaks live_baseline_drift, foreign_holding).
-- Append-only: INSERT and SELECT only, never UPDATE or DELETE; a new GO LIVE is a new row.
--
-- cash is numeric (the scale of desk.account cash), never float. positions is a JSON array of
-- objects {"symbol": venue symbol, "qty": decimal string}; quantities are strings, never numbers.

CREATE TABLE IF NOT EXISTS desk.live_baseline (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    captured_at timestamptz NOT NULL,
    cash numeric(24,8) NOT NULL CHECK (cash >= 0 AND cash < 'Infinity'::numeric),
    positions jsonb NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(positions) = 'array'),
    PRIMARY KEY (tenant_id, account_id, captured_at)
);

ALTER TABLE desk.live_baseline ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.live_baseline FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.live_baseline;
CREATE POLICY tenant_scope ON desk.live_baseline
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.live_baseline FROM PUBLIC;
REVOKE ALL ON desk.live_baseline FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.live_baseline TO desk_api;
GRANT SELECT ON desk.live_baseline TO desk_worker;
