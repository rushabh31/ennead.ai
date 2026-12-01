-- FIX-MKT2 (R3-10): a one-sided, zero or crossed quote is recorded as a "not executable"
-- observation instead of being dropped, so it supersedes the previous two-sided quote: a halt or
-- a broken book blocks new entries at once instead of leaving the last good quote "fresh".
--
-- `executable` defaults to true, so every stored row keeps its meaning (they were all two-sided
-- and uncrossed). Only quotes may be non-executable, and an executable quote keeps the old rule
-- (bid > 0, ask > 0, bid <= ask). The replacement CHECK is added NOT VALID and validated after,
-- so the table is not scanned under ACCESS EXCLUSIVE.

ALTER TABLE desk.market_observation
    ADD COLUMN IF NOT EXISTS executable boolean NOT NULL DEFAULT true;

-- Drop the 0013 shape check (unnamed: found by its definition).
DO $$
DECLARE c record;
BEGIN
    FOR c IN
        SELECT conname FROM pg_constraint
         WHERE conrelid = 'desk.market_observation'::regclass AND contype = 'c'
           AND pg_get_constraintdef(oid) LIKE '%kind = ''quote''%'
           AND conname <> 'market_observation_shape'
    LOOP
        EXECUTE format('ALTER TABLE desk.market_observation DROP CONSTRAINT %I', c.conname);
    END LOOP;
END $$;

ALTER TABLE desk.market_observation DROP CONSTRAINT IF EXISTS market_observation_shape;
ALTER TABLE desk.market_observation ADD CONSTRAINT market_observation_shape CHECK (
    (kind = 'quote' AND bid IS NOT NULL AND ask IS NOT NULL AND bid_size IS NOT NULL
        AND ask_size IS NOT NULL AND price IS NULL AND open IS NULL
        AND (NOT executable OR (bid > 0 AND ask > 0 AND bid <= ask)))
    OR (kind = 'trade' AND executable AND price IS NOT NULL AND size IS NOT NULL
        AND bid IS NULL AND open IS NULL)
    OR (kind = 'bar_1m' AND executable AND open IS NOT NULL AND high IS NOT NULL
        AND low IS NOT NULL AND close IS NOT NULL AND volume IS NOT NULL AND low <= high
        AND open BETWEEN low AND high AND close BETWEEN low AND high AND bid IS NULL
        AND price IS NULL)
) NOT VALID;
ALTER TABLE desk.market_observation VALIDATE CONSTRAINT market_observation_shape;

-- The data feed of a connection's universe (R3-10): explicit, default IEX, never assumed SIP.
-- IEX quotes are indicative (one exchange); the entry gates treat them as such.
ALTER TABLE desk.market_universe
    ADD COLUMN IF NOT EXISTS feed text NOT NULL DEFAULT 'iex';
ALTER TABLE desk.market_universe DROP CONSTRAINT IF EXISTS market_universe_feed;
ALTER TABLE desk.market_universe ADD CONSTRAINT market_universe_feed
    CHECK (feed IN ('iex', 'sip')) NOT VALID;
ALTER TABLE desk.market_universe VALIDATE CONSTRAINT market_universe_feed;
