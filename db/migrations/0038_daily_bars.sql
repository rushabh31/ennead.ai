-- 0038: stored daily bars for the daily-bar calibration (docs/superpowers/specs/2026-12-03-finding-edge-design.md,
-- 5.3, decision D-S part 1, method calib-d@1). Calibration only: nothing reads these rows to place an order.
--
-- desk.calibration_bar_daily: one row per (connection, symbol, feed, session date). Split and dividend
-- adjusted prices (Alpaca `adjustment=all`, timeframe 1Day). Alpaca daily history depth on the current
-- plan is unverified and was never exercised against the real service.
-- Written by the worker only, read by the API. Append-only: nobody holds UPDATE or DELETE. An
-- adjustment that changes past prices is a new fetch, compared by the data digest, never an UPDATE.

CREATE TABLE IF NOT EXISTS desk.calibration_bar_daily (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    feed text NOT NULL CHECK (feed IN ('iex','sip')),
    session_date date NOT NULL,
    open numeric(24,8) NOT NULL CHECK (open > 0),
    high numeric(24,8) NOT NULL CHECK (high > 0),
    low numeric(24,8) NOT NULL CHECK (low > 0),
    close numeric(24,8) NOT NULL CHECK (close > 0),
    volume numeric(24,8) NOT NULL CHECK (volume >= 0),
    received_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, connection_id, symbol, feed, session_date),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection,
    CHECK (low <= high)
);

ALTER TABLE desk.calibration_bar_daily ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.calibration_bar_daily FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.calibration_bar_daily;
CREATE POLICY tenant_scope ON desk.calibration_bar_daily
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.calibration_bar_daily FROM PUBLIC;
REVOKE ALL ON desk.calibration_bar_daily FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.calibration_bar_daily TO desk_worker;
GRANT SELECT ON desk.calibration_bar_daily TO desk_api;
