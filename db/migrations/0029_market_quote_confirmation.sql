-- 0029: per-symbol quote confirmation (R-E 4, round 3).
--
-- An unchanged quote inserts nothing (market_observation is append-only, ON CONFLICT DO NOTHING on
-- the venue timestamp), so a quiet IEX symbol aged into `stale_data` while the poller was healthy.
-- Each successful poll that returns the newest quote now records when it did so here. Freshness is
-- still computed when read: the base is max(venue_ts, confirmed_at) of the newest quote only,
-- never later than the reader's now, so a dead poller still lets the data age into stale.
CREATE TABLE IF NOT EXISTS desk.market_quote_confirmation (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    venue_ts timestamptz NOT NULL,
    confirmed_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, connection_id, symbol),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection
);

ALTER TABLE desk.market_quote_confirmation ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.market_quote_confirmation FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.market_quote_confirmation;
CREATE POLICY tenant_scope ON desk.market_quote_confirmation
    USING (tenant_id = desk.current_tenant()) WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.market_quote_confirmation FROM PUBLIC;
REVOKE ALL ON desk.market_quote_confirmation FROM desk_api, desk_worker, desk_research;
GRANT SELECT ON desk.market_quote_confirmation TO desk_api, desk_worker;
GRANT INSERT, UPDATE ON desk.market_quote_confirmation TO desk_worker;
