CREATE TABLE desk.decision (
    tenant_id uuid NOT NULL,
    decision_id uuid NOT NULL,
    run_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    mandate_id uuid NOT NULL,
    mandate_revision int NOT NULL,
    proposal jsonb NOT NULL,             -- contracts/schemas/proposal.v1.json
    proposal_digest text NOT NULL CHECK (proposal_digest LIKE 'sha256:%'),
    authority text NOT NULL CHECK (authority IN ('approval_required','mandate_authorized','research_only')),
    status text NOT NULL CHECK (status IN ('pending_approval','approved','auto_authorized','declined','expired','superseded','rejected')),
    expires_at timestamptz NOT NULL,     -- evaluated against the run clock (sim time for fixture runs)
    gate_message text,
    superseded_by uuid,
    created_at timestamptz NOT NULL,
    decided_at timestamptz,
    decided_by uuid,
    PRIMARY KEY (tenant_id, decision_id),
    UNIQUE (tenant_id, proposal_digest),
    FOREIGN KEY (tenant_id, run_id) REFERENCES desk.workflow_run
);

CREATE TABLE desk.approval (
    tenant_id uuid NOT NULL,
    approval_id uuid NOT NULL,
    decision_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    actor_user_id uuid,                  -- NULL when authorised by mandate authority
    proposal_digest text NOT NULL,
    expires_at timestamptz NOT NULL,
    disposition text NOT NULL CHECK (disposition IN ('approved','declined','mandate_authorized')),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, approval_id),
    UNIQUE (tenant_id, decision_id),
    FOREIGN KEY (tenant_id, decision_id) REFERENCES desk.decision
);

CREATE TABLE desk.idempotency_record (
    tenant_id uuid NOT NULL,
    scope text NOT NULL,                 -- e.g. 'POST /v1/mandates/{m}/runs'
    idem_key text NOT NULL CHECK (length(idem_key) BETWEEN 8 AND 200),
    request_hash text NOT NULL,
    response_status int NOT NULL,
    response_body jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, scope, idem_key)
);

-- Generalises appendix desk.entry_intent.
CREATE TABLE desk.order_intent (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    intent_id uuid NOT NULL,
    client_order_id text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('entry','exit','protective','flatten')),
    side text NOT NULL CHECK (side IN ('buy','sell')),
    order_type text NOT NULL CHECK (order_type IN ('limit','market','stop')),
    time_in_force text NOT NULL DEFAULT 'day',
    mandate_id uuid,
    run_id uuid,
    decision_id uuid,
    parent_intent_id uuid,
    decision_digest text NOT NULL,
    strategy_digest text NOT NULL,
    instrument_id text NOT NULL,
    quantity bigint NOT NULL CHECK (quantity > 0),
    limit_usd numeric(24,8) CHECK (limit_usd IS NULL OR (limit_usd > 0 AND limit_usd < 'Infinity'::numeric)),
    stop_usd numeric(24,8) CHECK (stop_usd IS NULL OR (stop_usd > 0 AND stop_usd < 'Infinity'::numeric)),
    fee_cap_usd numeric(24,8) NOT NULL CHECK (fee_cap_usd >= 0 AND fee_cap_usd < 'Infinity'::numeric),
    expires_at timestamptz NOT NULL,     -- wall clock dispatch validity
    state text NOT NULL CHECK (state IN ('risk_accepted','ready','submitting','acknowledged','partially_filled','filled','rejected','expired','canceled','cancel_pending','replace_pending','submission_unknown')),
    filled_qty bigint NOT NULL DEFAULT 0 CHECK (filled_qty >= 0),
    leaves_qty bigint NOT NULL CHECK (leaves_qty >= 0),
    broker_order_id text,
    native_status text,
    gateway text NOT NULL CHECK (gateway IN ('simulator','alpaca_paper','robinhood_mcp')),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, account_id, environment, intent_id),
    UNIQUE (tenant_id, account_id, environment, client_order_id),
    FOREIGN KEY (tenant_id, account_id, environment) REFERENCES desk.account,
    CHECK (filled_qty + leaves_qty <= quantity OR state = 'submission_unknown'),
    CHECK ((order_type = 'limit') = (limit_usd IS NOT NULL) OR order_type = 'stop'),
    CHECK (order_type <> 'stop' OR stop_usd IS NOT NULL)
);
CREATE INDEX order_intent_open ON desk.order_intent (tenant_id, account_id, environment)
    WHERE state IN ('risk_accepted','ready','submitting','acknowledged','partially_filled','cancel_pending','replace_pending','submission_unknown');

CREATE TABLE desk.risk_reservation (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    intent_id uuid NOT NULL,
    mandate_id uuid NOT NULL,
    reserved_usd numeric(24,8) NOT NULL CHECK (reserved_usd >= 0),   -- original reservation
    remaining_usd numeric(24,8) NOT NULL CHECK (remaining_usd >= 0), -- decreases as fills consume it
    state text NOT NULL CHECK (state IN ('held','released')),
    released_at timestamptz,
    PRIMARY KEY (tenant_id, account_id, environment, intent_id),
    FOREIGN KEY (tenant_id, account_id, environment, intent_id) REFERENCES desk.order_intent
);

-- Generalises appendix desk.outbox (event_type: entry.ready | exit.ready | protective.ready |
-- cancel.requested | replace.requested | flatten.ready).
CREATE TABLE desk.outbox (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    intent_id uuid NOT NULL,
    event_type text NOT NULL,
    seq bigint GENERATED ALWAYS AS IDENTITY,
    lease_owner text,
    lease_epoch bigint,                  -- writer_epoch of the claiming worker
    lease_expires_at timestamptz,
    attempts int NOT NULL DEFAULT 0,
    published_at timestamptz,
    PRIMARY KEY (tenant_id, account_id, environment, intent_id, event_type),
    FOREIGN KEY (tenant_id, account_id, environment, intent_id) REFERENCES desk.order_intent
);
CREATE INDEX outbox_pending ON desk.outbox (seq) WHERE published_at IS NULL;

CREATE TABLE desk.dispatch_attempt (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    intent_id uuid NOT NULL,
    event_type text NOT NULL,
    attempt_no int NOT NULL CHECK (attempt_no > 0),
    worker_id text NOT NULL,
    writer_epoch bigint NOT NULL,
    client_order_id text NOT NULL,
    started_at timestamptz NOT NULL DEFAULT now(),
    outcome text NOT NULL CHECK (outcome IN ('in_flight','accepted','rejected','unknown')),
    native_order_id text,
    native_status text,
    response_digest text,
    completed_at timestamptz,
    PRIMARY KEY (tenant_id, account_id, environment, intent_id, event_type, attempt_no),
    FOREIGN KEY (tenant_id, account_id, environment, intent_id) REFERENCES desk.order_intent
);

CREATE TABLE desk.pause_event (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    pause_epoch bigint NOT NULL,
    action text NOT NULL CHECK (action IN ('pause','resume')),
    scope text NOT NULL CHECK (scope IN ('account','mandate')),
    mandate_id uuid,
    reason text NOT NULL,
    actor_user_id uuid,
    in_flight int NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, account_id, environment, pause_epoch, action)
);

-- Atomic entry admission. Same parameters and semantics as the appendix function,
-- plus p_mandate/p_run/p_decision_id/p_gateway (all required here). Called only by
-- the trusted account service AFTER policy + authority checks, inside T1.
-- Raises 'invalid or expired terms' or 'account admission failed' or
-- 'mandate allocation exceeded' (SQLSTATE P0001); the caller maps them.
CREATE FUNCTION desk.reserve_entry(
    p_tenant uuid, p_account uuid, p_mode desk.environment, p_epoch bigint,
    p_intent uuid, p_client text, p_decision text, p_strategy text, p_symbol text,
    p_quantity bigint, p_limit numeric, p_fee numeric, p_expiry timestamptz,
    p_mandate uuid, p_run uuid, p_decision_id uuid, p_gateway text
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
       AND writer_epoch = p_epoch AND entry_enabled AND NOT paused AND egress_enabled
       AND available_usd >= cash_needed;
    IF NOT FOUND THEN RAISE EXCEPTION 'account admission failed'; END IF;
    UPDATE desk.mandate_allocation
       SET available_usd = available_usd - cash_needed,
           reserved_usd = reserved_usd + cash_needed
     WHERE (tenant_id, mandate_id) = (p_tenant, p_mandate) AND available_usd >= cash_needed;
    IF NOT FOUND THEN RAISE EXCEPTION 'mandate allocation exceeded'; END IF;
    INSERT INTO desk.order_intent
        (tenant_id, account_id, environment, intent_id, client_order_id, kind, side, order_type,
         mandate_id, run_id, decision_id, decision_digest, strategy_digest, instrument_id,
         quantity, limit_usd, fee_cap_usd, expires_at, state, leaves_qty, gateway)
    VALUES (p_tenant, p_account, p_mode, p_intent, p_client, 'entry', 'buy', 'limit',
            p_mandate, p_run, p_decision_id, p_decision, p_strategy, p_symbol,
            p_quantity, p_limit, p_fee, p_expiry, 'ready', p_quantity, p_gateway);
    INSERT INTO desk.risk_reservation
        (tenant_id, account_id, environment, intent_id, mandate_id, reserved_usd, remaining_usd, state)
    VALUES (p_tenant, p_account, p_mode, p_intent, p_mandate, cash_needed, cash_needed, 'held');
    INSERT INTO desk.outbox (tenant_id, account_id, environment, intent_id, event_type)
    VALUES (p_tenant, p_account, p_mode, p_intent, 'entry.ready');
END $$;

