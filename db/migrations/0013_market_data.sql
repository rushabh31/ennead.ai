-- 0013: real market data and news for wall-clock (Market) runs (task BE-MARKET).
--
-- Everything is tenant-scoped, keyed by the broker connection whose credentials read it. Freshness
-- is never stored: it is computed when read, from the newest venue timestamp and the caller's
-- wall clock, so a dead ingest loop shows up as stale data rather than as a stale "ok" flag.

-- Per-connection allowlist of real venue symbols for Market runs. A fixture instrument id
-- ('SYN:KITE') can never be listed. Fixture runs on Alpaca paper keep the operator symbol map.
CREATE TABLE IF NOT EXISTS desk.market_universe (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    enabled boolean NOT NULL DEFAULT true,
    max_quote_age_ms int NOT NULL DEFAULT 60000 CHECK (max_quote_age_ms BETWEEN 1000 AND 3600000),
    added_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, connection_id, symbol),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection
);

-- Quotes, trades and closed one-minute bars, append-only and idempotent on
-- (symbol, kind, venue timestamp). A bar is written only after its minute has closed. A quote
-- must be two-sided and uncrossed: a one-sided book can never make a symbol look fresh.
CREATE TABLE IF NOT EXISTS desk.market_observation (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    kind text NOT NULL CHECK (kind IN ('quote','trade','bar_1m')),
    venue_ts timestamptz NOT NULL,
    received_at timestamptz NOT NULL,
    feed text NOT NULL CHECK (feed IN ('iex','sip','otc')),
    bid numeric(24,8) CHECK (bid >= 0),
    ask numeric(24,8) CHECK (ask >= 0),
    bid_size numeric(24,8) CHECK (bid_size >= 0),
    ask_size numeric(24,8) CHECK (ask_size >= 0),
    price numeric(24,8) CHECK (price > 0),
    size numeric(24,8) CHECK (size >= 0),
    open numeric(24,8) CHECK (open > 0),
    high numeric(24,8) CHECK (high > 0),
    low numeric(24,8) CHECK (low > 0),
    close numeric(24,8) CHECK (close > 0),
    volume numeric(24,8) CHECK (volume >= 0),
    trade_count bigint CHECK (trade_count >= 0),
    vwap numeric(24,8) CHECK (vwap > 0),
    PRIMARY KEY (tenant_id, connection_id, symbol, kind, venue_ts),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection,
    CHECK (
        (kind = 'quote' AND bid > 0 AND ask > 0 AND bid <= ask AND bid_size IS NOT NULL
            AND ask_size IS NOT NULL AND price IS NULL AND open IS NULL)
        OR (kind = 'trade' AND price IS NOT NULL AND size IS NOT NULL AND bid IS NULL AND open IS NULL)
        OR (kind = 'bar_1m' AND open IS NOT NULL AND high IS NOT NULL AND low IS NOT NULL
            AND close IS NOT NULL AND volume IS NOT NULL AND low <= high
            AND open BETWEEN low AND high AND close BETWEEN low AND high AND bid IS NULL
            AND price IS NULL)
    )
);

-- Regular sessions from the venue calendar, as absolute instants.
CREATE TABLE IF NOT EXISTS desk.market_session (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    session_date date NOT NULL,
    open_at timestamptz NOT NULL,
    close_at timestamptz NOT NULL,
    fetched_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, connection_id, session_date),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection,
    CHECK (open_at < close_at)
);

-- Per-feed poll diagnostics. Never read by an entry decision.
CREATE TABLE IF NOT EXISTS desk.market_feed_status (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    feed_kind text NOT NULL CHECK (feed_kind IN ('quotes','trades','bars','calendar','news')),
    last_attempt_at timestamptz NOT NULL,
    last_success_at timestamptz,
    last_error text CHECK (last_error IS NULL OR length(last_error) <= 500),
    consecutive_failures int NOT NULL DEFAULT 0 CHECK (consecutive_failures >= 0),
    PRIMARY KEY (tenant_id, connection_id, feed_kind),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection
);

-- Vendor news headlines, idempotent on the vendor's article id. Article bodies are not stored.
-- A vendor headline is not proof of an issuer release: 'issuer_confirmed' is refused until a
-- migration adds a real primary-source feed.
CREATE TABLE IF NOT EXISTS desk.news_item (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    venue_id text NOT NULL CHECK (length(venue_id) BETWEEN 1 AND 64),
    published_at timestamptz NOT NULL,
    updated_at timestamptz NOT NULL,
    received_at timestamptz NOT NULL,
    headline text NOT NULL CHECK (length(headline) BETWEEN 1 AND 500),
    source text NOT NULL CHECK (length(source) <= 100),
    url text CHECK (url IS NULL OR (length(url) <= 2048 AND url ~ '^https?://')),
    symbols text[] NOT NULL CHECK (cardinality(symbols) <= 200),
    verification text NOT NULL DEFAULT 'vendor_reported' CHECK (verification = 'vendor_reported'),
    PRIMARY KEY (tenant_id, connection_id, venue_id),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection
);
CREATE INDEX IF NOT EXISTS news_item_published
    ON desk.news_item (tenant_id, connection_id, published_at);

DO $$
DECLARE t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['market_universe','market_observation','market_session',
                             'market_feed_status','news_item'] LOOP
        EXECUTE format('ALTER TABLE desk.%I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE desk.%I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('DROP POLICY IF EXISTS tenant_scope ON desk.%I', t);
        EXECUTE format('CREATE POLICY tenant_scope ON desk.%I USING (tenant_id = desk.current_tenant())'
                       ' WITH CHECK (tenant_id = desk.current_tenant())', t);
    END LOOP;
END $$;

-- The worker ingests (append-only observations and news; session and feed status are
-- refreshed). The API reads everything and edits the allowlist. Research gets nothing: news
-- reaches models only through /internal/v1, as data.
REVOKE ALL ON desk.market_universe, desk.market_observation, desk.market_session,
    desk.market_feed_status, desk.news_item FROM PUBLIC;
REVOKE ALL ON desk.market_universe, desk.market_observation, desk.market_session,
    desk.market_feed_status, desk.news_item FROM desk_api, desk_worker, desk_research;
GRANT SELECT ON desk.market_universe, desk.market_observation, desk.market_session,
    desk.market_feed_status, desk.news_item TO desk_api, desk_worker;
GRANT INSERT, UPDATE ON desk.market_universe TO desk_api;
GRANT INSERT ON desk.market_observation, desk.news_item TO desk_worker;
GRANT INSERT, UPDATE ON desk.market_session, desk.market_feed_status TO desk_worker;
