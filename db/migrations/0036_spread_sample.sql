-- 0036: measured spread samples (docs/superpowers/specs/2026-12-03-finding-edge-design.md, 3.1).
--
-- desk.spread_sample: one row per (connection, symbol, feed, session date, sample instant). The
-- half spread is the median (ask - bid) / (ask + bid) x 10000 of the valid quotes in [T, T + 60 s).
-- source 'history' = Alpaca historical quotes (never exercised against the real service);
-- 'stored' = quotes the ingest already keeps in desk.market_observation.
-- Written by the worker only, read by the API. Append-only: nobody holds UPDATE or DELETE.

CREATE TABLE IF NOT EXISTS desk.spread_sample (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    feed text NOT NULL CHECK (feed IN ('iex','sip')),
    session_date date NOT NULL,
    instant_min smallint NOT NULL CHECK (instant_min BETWEEN 0 AND 1439), -- minutes after New York midnight
    sampled_at timestamptz NOT NULL,
    half_spread_bp numeric(24,8) NOT NULL CHECK (half_spread_bp >= 0),
    quotes integer NOT NULL CHECK (quotes > 0),
    source text NOT NULL CHECK (source IN ('history','stored')),
    received_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, connection_id, symbol, feed, session_date, instant_min),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection
);

ALTER TABLE desk.spread_sample ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.spread_sample FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.spread_sample;
CREATE POLICY tenant_scope ON desk.spread_sample
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.spread_sample FROM PUBLIC;
REVOKE ALL ON desk.spread_sample FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.spread_sample TO desk_worker;
GRANT SELECT ON desk.spread_sample TO desk_api;
