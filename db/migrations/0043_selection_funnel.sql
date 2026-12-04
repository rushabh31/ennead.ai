-- 0043: selection funnel (Rust design §5, 20 DoD; plan 2026-12-04 W0/S1). One row per mandate,
-- symbol, session date and bar where the scan's verdict changed: a scan "no" with its per-pair
-- codes, or the candidate record of a run that did start (run_id set). `scan_key` is a plain
-- column: a review mandate reuses one day key across bars, so it cannot be the key.
-- `pairs` is the PairOutcome list, `inputs` the features, spread and quote age it saw (money as
-- Decimal strings). `codes_digest` = sha256 of the sorted `strategy_version:code` list plus
-- `qualified`; a row is written only when it differs from the latest one of that mandate, symbol
-- and session date. Append-only: the app roles hold SELECT and INSERT, never UPDATE or DELETE.
CREATE TABLE IF NOT EXISTS desk.selection_funnel (
    tenant_id uuid NOT NULL,
    funnel_id uuid NOT NULL DEFAULT gen_random_uuid(),
    mandate_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    symbol text NOT NULL,
    session_date date NOT NULL,
    bar integer NOT NULL CHECK (bar BETWEEN 0 AND 389),
    scan_key text NOT NULL,
    qualified boolean NOT NULL,
    reason_code text,
    pairs jsonb NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(pairs) = 'array'),
    inputs jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(inputs) = 'object'),
    codes_digest text NOT NULL CHECK (codes_digest LIKE 'sha256:%'),
    run_id uuid,
    as_of timestamptz NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, funnel_id),
    UNIQUE (tenant_id, mandate_id, symbol, session_date, bar),
    FOREIGN KEY (tenant_id, mandate_id) REFERENCES desk.mandate,
    FOREIGN KEY (tenant_id, account_id, environment) REFERENCES desk.account,
    FOREIGN KEY (tenant_id, run_id) REFERENCES desk.workflow_run
);
CREATE INDEX IF NOT EXISTS selection_funnel_by_account
    ON desk.selection_funnel (tenant_id, account_id, session_date DESC, symbol, bar);

ALTER TABLE desk.selection_funnel ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.selection_funnel FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.selection_funnel;
CREATE POLICY tenant_scope ON desk.selection_funnel
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.selection_funnel FROM PUBLIC;
REVOKE ALL ON desk.selection_funnel FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.selection_funnel TO desk_api, desk_worker;
