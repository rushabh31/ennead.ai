-- 0035: real desk (docs/superpowers/specs/2026-12-02-real-desk-design.md, 3.2 and 5.5).
--
-- desk.tenant.workspace_kind: 'demo' (default: every existing database, test and mock) or 'real'.
-- desk.market_universe.origin: 'owner' rows are today's rows; 'discovery' rows are written by the
-- worker for the daily shortlist (storage::discovery::sync_discovery_universe decides which; the
-- worker may insert and delete only those rows).
-- desk.discovery_policy: one mutable row per connection, changed by a person through the API.
-- desk.discovery_state: progress of the running scan and the worker's own modes; diagnostics only.
-- desk.discovery_scan, desk.discovery_candidate, desk.discovery_proposal: append-only; nobody holds
-- UPDATE or DELETE (as 0028 and 0034: the missing grants are the guard).
-- desk.mandate_discovery: whether a mandate trades the shortlist, kept outside the digested policy.

ALTER TABLE desk.tenant ADD COLUMN IF NOT EXISTS workspace_kind text NOT NULL DEFAULT 'demo'
    CHECK (workspace_kind IN ('demo','real'));

ALTER TABLE desk.market_universe ADD COLUMN IF NOT EXISTS origin text NOT NULL DEFAULT 'owner'
    CHECK (origin IN ('owner','discovery'));

CREATE TABLE IF NOT EXISTS desk.discovery_policy (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    policy jsonb NOT NULL,
    revision integer NOT NULL DEFAULT 1 CHECK (revision >= 1),
    updated_by uuid,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, connection_id),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection
);

CREATE TABLE IF NOT EXISTS desk.discovery_state (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    session_date date,
    phase text NOT NULL
        CHECK (phase IN ('idle','sources','filter','backfill','calibrate','rank','done','failed')),
    total integer NOT NULL DEFAULT 0 CHECK (total >= 0),
    done integer NOT NULL DEFAULT 0 CHECK (done >= 0),
    phase_started_at timestamptz NOT NULL,
    last_error text CHECK (last_error IS NULL OR length(last_error) <= 500),
    scan_mode text NOT NULL DEFAULT 'off' CHECK (scan_mode IN ('off','paper','paper+live')),
    live_mode text NOT NULL DEFAULT 'off' CHECK (live_mode IN ('off','exits_only','enabled')),
    seen_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, connection_id),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection
);

CREATE TABLE IF NOT EXISTS desk.discovery_scan (
    tenant_id uuid NOT NULL,
    scan_id uuid NOT NULL DEFAULT gen_random_uuid(),
    connection_id uuid NOT NULL,
    session_date date NOT NULL,
    policy_revision integer NOT NULL,
    policy jsonb NOT NULL,
    source_status jsonb NOT NULL,
    considered integer NOT NULL CHECK (considered >= 0),
    passed_filter integer NOT NULL CHECK (passed_filter >= 0),
    calibrated integer NOT NULL CHECK (calibrated >= 0),
    with_edge integer NOT NULL CHECK (with_edge >= 0),
    digest text NOT NULL CHECK (digest LIKE 'sha256:%'),
    finished_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, scan_id),
    UNIQUE (tenant_id, connection_id, session_date),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection
);

CREATE TABLE IF NOT EXISTS desk.discovery_candidate (
    tenant_id uuid NOT NULL,
    scan_id uuid NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    name text,
    origins text[] NOT NULL,
    rank integer NOT NULL CHECK (rank >= 1),
    state text NOT NULL CHECK (state IN ('eligible','skipped')),
    reason_code text,
    last_price numeric(24,8),
    prev_dollar_volume numeric(24,2),
    spread_bp numeric(12,4),
    calibration_id uuid,
    strategy_version_id text REFERENCES desk.strategy_version,
    score_bp numeric(12,4),
    ev_net numeric(24,2),
    es95 numeric(24,2),
    lower_bound numeric(24,2),
    valid_until timestamptz,
    PRIMARY KEY (tenant_id, scan_id, symbol),
    FOREIGN KEY (tenant_id, scan_id) REFERENCES desk.discovery_scan
);

CREATE TABLE IF NOT EXISTS desk.discovery_proposal (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    session_date date NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    reason_code text NOT NULL CHECK (reason_code IN ('news','sector','earnings','other')),
    proposed_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, connection_id, session_date, symbol),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection
);

CREATE TABLE IF NOT EXISTS desk.mandate_discovery (
    tenant_id uuid NOT NULL,
    mandate_id uuid NOT NULL,
    follow_discovery boolean NOT NULL DEFAULT false,
    updated_by uuid,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, mandate_id),
    FOREIGN KEY (tenant_id, mandate_id) REFERENCES desk.mandate
);

-- RLS and grants.
DO $$
DECLARE t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['discovery_policy','discovery_state','discovery_scan',
                             'discovery_candidate','discovery_proposal','mandate_discovery'] LOOP
        EXECUTE format('ALTER TABLE desk.%I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE desk.%I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('DROP POLICY IF EXISTS tenant_scope ON desk.%I', t);
        EXECUTE format('CREATE POLICY tenant_scope ON desk.%I
                            USING (tenant_id = desk.current_tenant())
                            WITH CHECK (tenant_id = desk.current_tenant())', t);
        EXECUTE format('REVOKE ALL ON desk.%I FROM PUBLIC', t);
        EXECUTE format('REVOKE ALL ON desk.%I FROM desk_api, desk_worker, desk_research', t);
    END LOOP;
END $$;

-- The worker adds and removes only its own rows: INSERT and DELETE, never UPDATE (so it can never
-- re-enable an owner-disabled symbol, and crates/storage/tests/market_data.rs role_grants_are_minimal
-- still holds), and the restrictive policies confine both to origin = 'discovery'. A discovery row
-- that leaves the watchlist is deleted, not disabled.
GRANT INSERT, DELETE ON desk.market_universe TO desk_worker;
DROP POLICY IF EXISTS worker_inserts_discovery ON desk.market_universe;
CREATE POLICY worker_inserts_discovery ON desk.market_universe AS RESTRICTIVE FOR INSERT TO desk_worker
    WITH CHECK (origin = 'discovery');
DROP POLICY IF EXISTS worker_deletes_discovery ON desk.market_universe;
CREATE POLICY worker_deletes_discovery ON desk.market_universe AS RESTRICTIVE FOR DELETE TO desk_worker
    USING (origin = 'discovery');

GRANT SELECT, INSERT, UPDATE ON desk.discovery_policy TO desk_api;
GRANT SELECT ON desk.discovery_policy TO desk_worker;
GRANT SELECT, INSERT, UPDATE ON desk.discovery_state TO desk_worker;
GRANT SELECT ON desk.discovery_state TO desk_api;
GRANT SELECT, INSERT ON desk.discovery_scan, desk.discovery_candidate TO desk_worker;
GRANT SELECT ON desk.discovery_scan, desk.discovery_candidate TO desk_api;
GRANT SELECT, INSERT ON desk.discovery_proposal TO desk_api;
GRANT SELECT ON desk.discovery_proposal TO desk_worker;
GRANT SELECT, INSERT, UPDATE ON desk.mandate_discovery TO desk_api;
GRANT SELECT ON desk.mandate_discovery TO desk_worker;
