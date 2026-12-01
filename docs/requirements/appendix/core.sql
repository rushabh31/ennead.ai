-- PostgreSQL 16+ reference slice for long-only, USD, whole-share entries.
-- Run in an empty database. The caller owns migration, not application credentials.
CREATE SCHEMA desk;
CREATE TYPE desk.environment AS ENUM ('paper', 'live');

CREATE TABLE desk.account (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    writer_epoch bigint NOT NULL CHECK (writer_epoch > 0),
    available_usd numeric(24,8) NOT NULL CHECK (available_usd >= 0 AND available_usd < 'Infinity'::numeric),
    reserved_usd numeric(24,8) NOT NULL DEFAULT 0 CHECK (reserved_usd >= 0 AND reserved_usd < 'Infinity'::numeric),
    entry_enabled boolean NOT NULL DEFAULT false,
    PRIMARY KEY (tenant_id, account_id, environment)
);

CREATE TABLE desk.entry_intent (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    intent_id uuid NOT NULL,
    client_order_id text NOT NULL,
    decision_digest text NOT NULL,
    strategy_digest text NOT NULL,
    instrument_id text NOT NULL,
    quantity bigint NOT NULL CHECK (quantity > 0),
    limit_usd numeric(24,8) NOT NULL CHECK (limit_usd > 0 AND limit_usd < 'Infinity'::numeric),
    fee_cap_usd numeric(24,8) NOT NULL CHECK (fee_cap_usd >= 0 AND fee_cap_usd < 'Infinity'::numeric),
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, account_id, environment, intent_id),
    UNIQUE (tenant_id, account_id, environment, client_order_id),
    FOREIGN KEY (tenant_id, account_id, environment)
        REFERENCES desk.account
);

CREATE TABLE desk.outbox (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    intent_id uuid NOT NULL,
    event_type text NOT NULL,
    seq bigint GENERATED ALWAYS AS IDENTITY,
    published_at timestamptz,
    PRIMARY KEY (tenant_id, account_id, environment, intent_id, event_type),
    FOREIGN KEY (tenant_id, account_id, environment, intent_id)
        REFERENCES desk.entry_intent
);
CREATE INDEX outbox_pending ON desk.outbox (seq) WHERE published_at IS NULL;

CREATE TABLE desk.fill (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    intent_id uuid NOT NULL,
    broker_execution_id text NOT NULL,
    quantity bigint NOT NULL CHECK (quantity > 0),
    price_usd numeric(24,8) NOT NULL CHECK (price_usd > 0 AND price_usd < 'Infinity'::numeric),
    venue_time timestamptz NOT NULL,
    received_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (tenant_id, account_id, environment, broker_execution_id),
    FOREIGN KEY (tenant_id, account_id, environment, intent_id)
        REFERENCES desk.entry_intent
);

CREATE FUNCTION desk.current_tenant() RETURNS uuid
LANGUAGE sql STABLE AS $$
    SELECT NULLIF(current_setting('desk.tenant_id', true), '')::uuid
$$;

DO $$
DECLARE rel text;
BEGIN
    FOREACH rel IN ARRAY ARRAY['account','entry_intent','outbox','fill'] LOOP
        EXECUTE format('ALTER TABLE desk.%I ENABLE ROW LEVEL SECURITY', rel);
        EXECUTE format('ALTER TABLE desk.%I FORCE ROW LEVEL SECURITY', rel);
        EXECUTE format('CREATE POLICY tenant_scope ON desk.%I
            USING (tenant_id = desk.current_tenant())
            WITH CHECK (tenant_id = desk.current_tenant())', rel);
    END LOOP;
END $$;

-- Invoked once by the trusted risk service AFTER its policy and authority checks.
-- A duplicate intent rolls back its attempted cash update in the same transaction.
-- The API then returns the existing intent only after verifying request digest.
CREATE FUNCTION desk.reserve_entry(
    p_tenant uuid, p_account uuid, p_mode desk.environment, p_epoch bigint,
    p_intent uuid, p_client text, p_decision text, p_strategy text, p_symbol text,
    p_quantity bigint, p_limit numeric, p_fee numeric, p_expiry timestamptz
) RETURNS void LANGUAGE plpgsql SECURITY INVOKER AS $$
DECLARE cash_needed numeric := p_quantity * p_limit + p_fee;
BEGIN
    IF p_quantity IS NULL OR p_quantity <= 0 OR p_limit IS NULL OR p_limit <= 0
       OR p_limit >= 'Infinity'::numeric OR p_fee >= 'Infinity'::numeric
       OR p_fee IS NULL OR p_fee < 0 OR p_limit <> round(p_limit, 8)
       OR p_fee <> round(p_fee, 8) OR p_expiry IS NULL
       OR p_expiry <= clock_timestamp() THEN
        RAISE EXCEPTION 'invalid or expired terms';
    END IF;
    UPDATE desk.account
       SET available_usd = available_usd - cash_needed,
           reserved_usd = reserved_usd + cash_needed
     WHERE (tenant_id, account_id, environment) = (p_tenant, p_account, p_mode)
       AND writer_epoch = p_epoch AND entry_enabled AND available_usd >= cash_needed;
    IF NOT FOUND THEN RAISE EXCEPTION 'account admission failed'; END IF;
    INSERT INTO desk.entry_intent
        (tenant_id, account_id, environment, intent_id, client_order_id,
         decision_digest, strategy_digest, instrument_id, quantity, limit_usd,
         fee_cap_usd, expires_at)
    VALUES (p_tenant,p_account,p_mode,p_intent,p_client,p_decision,p_strategy,
            p_symbol,p_quantity,p_limit,p_fee,p_expiry);
    INSERT INTO desk.outbox
        (tenant_id,account_id,environment,intent_id,event_type)
    VALUES (p_tenant,p_account,p_mode,p_intent,'entry.ready');
END $$;
REVOKE ALL ON ALL FUNCTIONS IN SCHEMA desk FROM PUBLIC;
