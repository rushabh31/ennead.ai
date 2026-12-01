-- Generalises appendix desk.fill. intent_id NULL => external/manual activity workflow.
CREATE TABLE desk.execution (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    broker_execution_id text NOT NULL,
    intent_id uuid,
    side text NOT NULL CHECK (side IN ('buy','sell')),
    instrument_id text NOT NULL,
    quantity bigint NOT NULL CHECK (quantity > 0),
    price_usd numeric(24,8) NOT NULL CHECK (price_usd > 0 AND price_usd < 'Infinity'::numeric),
    fee_usd numeric(24,8) NOT NULL DEFAULT 0 CHECK (fee_usd >= 0 AND fee_usd < 'Infinity'::numeric),
    venue_time timestamptz NOT NULL,
    received_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    source text NOT NULL CHECK (source IN ('simulation','alpaca_paper','robinhood_mcp')),
    payload_digest text NOT NULL,
    status text NOT NULL DEFAULT 'active' CHECK (status IN ('active','busted','corrected')),
    PRIMARY KEY (tenant_id, account_id, environment, broker_execution_id),
    FOREIGN KEY (tenant_id, account_id, environment, intent_id) REFERENCES desk.order_intent
);

CREATE TABLE desk.inbox (
    tenant_id uuid NOT NULL,
    consumer text NOT NULL,              -- e.g. 'broker.executions', 'broker.order_updates'
    message_key text NOT NULL,
    payload_digest text NOT NULL,
    disposition jsonb NOT NULL,
    received_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, consumer, message_key)
);

CREATE TABLE desk.journal_transaction (
    tenant_id uuid NOT NULL,
    journal_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    source_key text NOT NULL,            -- immutable economic source, e.g. 'exec:E1', 'fee:E1', 'usage:<attempt>'
    kind text NOT NULL CHECK (kind IN ('opening','entry_fill','exit_fill','fee','model_charge','allocation','reversal','adjustment','external_activity')),
    mandate_id uuid,
    run_id uuid,
    reverses uuid,
    occurred_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, journal_id),
    UNIQUE (tenant_id, source_key)
);

-- ledger_account vocabulary (contract, see design doc 6.4):
--  cash:broker:trade_date | cash:broker:settled | securities:<instrument_id> | equity:opening
--  expense:broker_fees | expense:research:llm | expense:allocated:other | payable:model_provider
--  payable:platform_allocation | pnl:realized
CREATE TABLE desk.posting (
    tenant_id uuid NOT NULL,
    journal_id uuid NOT NULL,
    line int NOT NULL CHECK (line > 0),
    ledger_account text NOT NULL,
    currency char(3) NOT NULL DEFAULT 'USD',
    amount numeric(24,8) NOT NULL CHECK (amount <> 0 AND amount > '-Infinity'::numeric AND amount < 'Infinity'::numeric),
    mandate_id uuid,
    instrument_id text,
    PRIMARY KEY (tenant_id, journal_id, line),
    FOREIGN KEY (tenant_id, journal_id) REFERENCES desk.journal_transaction
);

CREATE FUNCTION desk.check_journal_balanced() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM desk.posting
         WHERE tenant_id = NEW.tenant_id AND journal_id = NEW.journal_id
         GROUP BY currency HAVING sum(amount) <> 0
    ) THEN
        RAISE EXCEPTION 'journal % is not balanced per currency', NEW.journal_id;
    END IF;
    RETURN NULL;
END $$;
CREATE CONSTRAINT TRIGGER posting_balanced AFTER INSERT OR UPDATE ON desk.posting
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION desk.check_journal_balanced();

CREATE TABLE desk.lot (
    tenant_id uuid NOT NULL,
    lot_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    mandate_id uuid NOT NULL,
    instrument_id text NOT NULL,
    open_execution_id text NOT NULL,
    opened_at timestamptz NOT NULL,
    quantity_initial bigint NOT NULL CHECK (quantity_initial > 0),
    quantity_open bigint NOT NULL CHECK (quantity_open >= 0),
    unit_cost_usd numeric(24,8) NOT NULL CHECK (unit_cost_usd > 0),
    PRIMARY KEY (tenant_id, lot_id),
    CHECK (quantity_open <= quantity_initial)
);
CREATE INDEX lot_open_fifo ON desk.lot (tenant_id, account_id, environment, mandate_id, instrument_id, opened_at, lot_id) WHERE quantity_open > 0;

CREATE TABLE desk.lot_match (
    tenant_id uuid NOT NULL,
    match_id uuid NOT NULL,
    lot_id uuid NOT NULL,
    close_execution_id text NOT NULL,
    quantity bigint NOT NULL CHECK (quantity > 0),
    basis_usd numeric(24,8) NOT NULL,
    proceeds_usd numeric(24,8) NOT NULL,
    realized_usd numeric(24,8) NOT NULL,
    PRIMARY KEY (tenant_id, match_id),
    UNIQUE (tenant_id, lot_id, close_execution_id),
    FOREIGN KEY (tenant_id, lot_id) REFERENCES desk.lot
);

CREATE TABLE desk.mark (
    session_id text NOT NULL,
    instrument_id text NOT NULL,
    bar int NOT NULL,
    at timestamptz NOT NULL,
    price_usd numeric(24,8) NOT NULL CHECK (price_usd > 0),
    convention text NOT NULL DEFAULT 'close',
    PRIMARY KEY (session_id, instrument_id, bar)
);

CREATE TABLE desk.position_episode (
    tenant_id uuid NOT NULL,
    episode_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    mandate_id uuid NOT NULL,
    run_id uuid NOT NULL,
    instrument_id text NOT NULL,
    strategy_version_id text NOT NULL,
    exit_policy jsonb NOT NULL,          -- pinned at first fill
    held_qty bigint NOT NULL CHECK (held_qty >= 0),
    desired_protective_qty bigint NOT NULL CHECK (desired_protective_qty >= 0),
    confirmed_protective_qty bigint NOT NULL CHECK (confirmed_protective_qty >= 0),
    scale_out_done boolean NOT NULL DEFAULT false,
    state text NOT NULL CHECK (state IN ('open','closing','closed')),
    opened_at timestamptz NOT NULL,
    closed_at timestamptz,
    PRIMARY KEY (tenant_id, episode_id),
    UNIQUE (tenant_id, run_id),
    CHECK (confirmed_protective_qty <= held_qty)
);

CREATE TABLE desk.reconciliation_break (
    tenant_id uuid NOT NULL,
    break_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    kind text NOT NULL CHECK (kind IN ('conflicting_execution','unknown_submission','cash_mismatch','position_mismatch','external_activity','uncovered_quantity','writer_conflict','schema_drift')),
    severity text NOT NULL CHECK (severity IN ('info','warning','critical')),
    details jsonb NOT NULL,
    status text NOT NULL DEFAULT 'open' CHECK (status IN ('open','resolved')),
    disposition text,
    created_at timestamptz NOT NULL DEFAULT now(),
    resolved_at timestamptz,
    PRIMARY KEY (tenant_id, break_id)
);
CREATE INDEX reconciliation_break_open ON desk.reconciliation_break (tenant_id, account_id, environment) WHERE status = 'open';

CREATE TABLE desk.broker_cursor (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    stream text NOT NULL,
    cursor_value text NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, connection_id, stream)
);

