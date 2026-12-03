-- 0041: fill quality (firm review #4). One row per booked execution, written in the booking
-- transaction: the intent's kind and order type, the price the cost model assumed (the limit of a
-- limit order, the trigger of a stop; NULL for a market order, which carries no price), the
-- realized price, signed slippage in bp (positive = worse than modelled; NULL without a modelled
-- price) and the intent's filled fraction after this fill. Append-only; keyed on the execution's
-- source key, so a fill is recorded exactly once. No CHECK a real fill could break: a booking must
-- never fail on this row.
CREATE TABLE IF NOT EXISTS desk.fill_quality (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    source_key text NOT NULL,                -- 'exec:' || desk.execution.broker_execution_id
    broker_execution_id text NOT NULL,
    intent_id uuid NOT NULL,
    kind text NOT NULL,
    order_type text NOT NULL,
    side text NOT NULL,
    gateway text NOT NULL,
    modelled_usd numeric(24,8),
    realized_usd numeric(24,8) NOT NULL,
    slippage_bp numeric(24,8),
    fill_qty bigint NOT NULL,
    intent_filled_qty bigint NOT NULL,
    intent_qty bigint NOT NULL,
    filled_fraction numeric(24,8),
    venue_time timestamptz NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, account_id, environment, source_key),
    FOREIGN KEY (tenant_id, account_id, environment, broker_execution_id) REFERENCES desk.execution
);
CREATE INDEX IF NOT EXISTS fill_quality_latest
    ON desk.fill_quality (tenant_id, account_id, environment, order_type, venue_time DESC);

ALTER TABLE desk.fill_quality ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.fill_quality FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.fill_quality;
CREATE POLICY tenant_scope ON desk.fill_quality
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.fill_quality FROM PUBLIC;
REVOKE ALL ON desk.fill_quality FROM desk_api, desk_worker, desk_research;
-- Both roles book executions (as for desk.execution); neither may change a row.
GRANT SELECT, INSERT ON desk.fill_quality TO desk_api, desk_worker;
