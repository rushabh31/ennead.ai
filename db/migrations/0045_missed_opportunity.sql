-- 0045: missed-opportunity ledger (Rust design §3B, 6, 8, 16E-13; plan 2026-12-04 W0/S3). One row
-- per entry intent that ended unsent, written where the expired or revoked entry is disposed of:
-- the last refusal code of its attempts, how many send attempts were held (`refusals`), the entry
-- cap (the decision's limit price), the mandate's slippage tolerance and the last quote seen
-- (NULL when there was none). Prices use the desk's numeric(24,8) money scale. Keyed on the
-- intent, so it is written once. Append-only.
CREATE TABLE IF NOT EXISTS desk.missed_opportunity (
    tenant_id uuid NOT NULL,
    intent_id uuid NOT NULL,
    run_id uuid NOT NULL,
    decision_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    symbol text NOT NULL,
    code text NOT NULL
        CHECK (code IN ('SKIPPED_PRICE','STALE_DATA','BID_AT_STOP','ENTRY_EXPIRED')),
    entry_cap numeric(24,8) NOT NULL CHECK (entry_cap > 0),
    max_slippage_bp numeric(24,8) NOT NULL CHECK (max_slippage_bp >= 0),
    bid numeric(24,8),
    ask numeric(24,8),
    quote_at timestamptz,
    refusals integer NOT NULL CHECK (refusals >= 0),
    at timestamptz NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, intent_id),
    FOREIGN KEY (tenant_id, account_id, environment) REFERENCES desk.account,
    FOREIGN KEY (tenant_id, run_id) REFERENCES desk.workflow_run
);
CREATE INDEX IF NOT EXISTS missed_opportunity_by_account
    ON desk.missed_opportunity (tenant_id, account_id, at DESC);

ALTER TABLE desk.missed_opportunity ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.missed_opportunity FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.missed_opportunity;
CREATE POLICY tenant_scope ON desk.missed_opportunity
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.missed_opportunity FROM PUBLIC;
REVOKE ALL ON desk.missed_opportunity FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.missed_opportunity TO desk_api, desk_worker;
