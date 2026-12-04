-- 0049: intraday spread re-checks (docs/superpowers/specs/2026-12-04-intraday-spread-recheck-design.md;
-- owner request 2026-12-04, option A).
--
-- During a paper connection's session the account worker re-measures the spread of the day's
-- SPREAD_WIDE candidates on the last hour of quotes, at most once per slot (minutes after midnight
-- New York time). The next day's discovery scan reads the newest measurement of the most recent
-- earlier session: a spread at most max_spread_bp lifts SPREAD_WIDE and ranks the symbol first for
-- the new-symbol cap. Calibration costs and the run-time spread gate do not read this table.
--
-- Append-only: the worker inserts and reads, the API reads; nobody updates or deletes.

CREATE TABLE IF NOT EXISTS desk.discovery_spread_recheck (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    session_date date NOT NULL,
    slot smallint NOT NULL CHECK (slot BETWEEN 0 AND 1439),
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    checked_at timestamptz NOT NULL,
    spread_bp numeric(12,4) CHECK (spread_bp IS NULL OR spread_bp >= 0),
    samples integer NOT NULL CHECK (samples >= 0),
    passed boolean NOT NULL,
    PRIMARY KEY (tenant_id, connection_id, session_date, slot, symbol),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection,
    -- A pass needs a measurement.
    CHECK (NOT passed OR spread_bp IS NOT NULL)
);

ALTER TABLE desk.discovery_spread_recheck ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.discovery_spread_recheck FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.discovery_spread_recheck;
CREATE POLICY tenant_scope ON desk.discovery_spread_recheck
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());
REVOKE ALL ON desk.discovery_spread_recheck FROM PUBLIC;
REVOKE ALL ON desk.discovery_spread_recheck FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.discovery_spread_recheck TO desk_worker;
GRANT SELECT ON desk.discovery_spread_recheck TO desk_api;
