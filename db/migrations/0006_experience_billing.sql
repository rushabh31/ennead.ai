CREATE TABLE desk.trace_event (
    tenant_id uuid NOT NULL,
    run_id uuid NOT NULL,
    seq bigint NOT NULL CHECK (seq > 0),
    event_id uuid NOT NULL,
    event_type text NOT NULL,
    schema_version int NOT NULL DEFAULT 1,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    decision_id uuid,
    parent_event_ids text[] NOT NULL DEFAULT '{}',
    correlation_id uuid NOT NULL,
    causation_id uuid,
    producer text NOT NULL,              -- 'research.<role>' | 'account.gateway' | 'account.supervisor' | 'api' | 'market.resolve'
    producer_key text NOT NULL,          -- logical idempotency key per producer
    occurred_at timestamptz NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    strategy_version text,
    evidence_refs text[] NOT NULL DEFAULT '{}',
    summary text NOT NULL,
    payload jsonb NOT NULL DEFAULT '{}'::jsonb,
    display_bar int CHECK (display_bar BETWEEN 0 AND 23),
    display_role smallint CHECK (display_role BETWEEN -1 AND 8),
    display_kind text CHECK (display_kind IN ('Observe','Decision','Order','Buy','Sell','Gate','Review')),
    display_title text,
    display_detail text,
    display_qty int NOT NULL DEFAULT 0,
    display_price numeric(24,8) NOT NULL DEFAULT 0,
    tape boolean NOT NULL DEFAULT false, -- true for the 16-event candle-tape track
    PRIMARY KEY (tenant_id, run_id, seq),
    UNIQUE (tenant_id, event_id),
    UNIQUE (tenant_id, run_id, producer, producer_key),
    FOREIGN KEY (tenant_id, run_id) REFERENCES desk.workflow_run,
    CHECK (NOT tape OR (display_bar IS NOT NULL AND display_role IS NOT NULL AND display_kind IS NOT NULL AND display_title IS NOT NULL))
);

CREATE TABLE desk.projection_watermark (
    tenant_id uuid NOT NULL,
    projection text NOT NULL,
    watermark bigint NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, projection)
);

CREATE TABLE desk.receipt_revision (
    tenant_id uuid NOT NULL,
    run_id uuid NOT NULL,
    revision int NOT NULL CHECK (revision > 0),
    trade_id uuid,
    status text NOT NULL CHECK (status IN ('provisional','final')),
    body jsonb NOT NULL,                 -- contracts/schemas/receipt.v1.json
    journal_watermark text NOT NULL,
    usage_watermark text NOT NULL,
    adjusting_event_id uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, run_id, revision),
    FOREIGN KEY (tenant_id, run_id) REFERENCES desk.workflow_run
);

CREATE TABLE desk.charge_allocation (
    tenant_id uuid NOT NULL,
    allocation_id uuid NOT NULL,
    pool_id text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('shared_research','other_compute')),
    beneficiary_decision_id uuid NOT NULL,
    run_id uuid NOT NULL,
    weight numeric(12,10) NOT NULL CHECK (weight > 0 AND weight <= 1),
    amount_usd numeric(24,8) NOT NULL CHECK (amount_usd >= 0),
    policy_version text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, allocation_id),
    UNIQUE (tenant_id, pool_id, beneficiary_decision_id)
);

CREATE TABLE desk.evaluation (
    tenant_id uuid NOT NULL,
    evaluation_id uuid NOT NULL,
    strategy_version_id text NOT NULL REFERENCES desk.strategy_version,
    dataset text NOT NULL CHECK (dataset IN ('Earnings session','Wide-spread session')),
    capital_usd numeric(24,8) NOT NULL CHECK (capital_usd >= 2050),
    account_id uuid NOT NULL,            -- isolated evaluation account (account_kind = 'evaluation')
    status text NOT NULL CHECK (status IN ('running','complete','failed')),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, evaluation_id)
);

CREATE TABLE desk.evaluation_variant (
    tenant_id uuid NOT NULL,
    evaluation_id uuid NOT NULL,
    variant text NOT NULL CHECK (variant IN ('baseline','news_analyst','full_team')),
    run_id uuid NOT NULL,
    net_result_usd numeric(24,8),
    trade_count int,
    decision_delay_ms bigint,
    skips int,
    model_cost_usd numeric(24,8),
    PRIMARY KEY (tenant_id, evaluation_id, variant),
    FOREIGN KEY (tenant_id, evaluation_id) REFERENCES desk.evaluation
);

-- Cross-tenant work discovery for workers (returns ids only; owner-defined).
CREATE FUNCTION desk.tenants_with_pending_work() RETURNS SETOF uuid
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = desk, pg_temp AS $$
    SELECT DISTINCT tenant_id FROM desk.outbox WHERE published_at IS NULL
    UNION SELECT DISTINCT tenant_id FROM desk.run_clock WHERE NOT terminal
    UNION SELECT DISTINCT tenant_id FROM desk.position_episode WHERE state <> 'closed'
    UNION SELECT DISTINCT tenant_id FROM desk.account_writer_lease
$$;

-- Notify listeners (API SSE fan-out) after a trace event commits.
CREATE FUNCTION desk.notify_trace() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_notify('desk_trace', NEW.tenant_id::text || ':' || NEW.run_id::text || ':' || NEW.seq::text);
    RETURN NULL;
END $$;
CREATE TRIGGER trace_event_notify AFTER INSERT ON desk.trace_event
    FOR EACH ROW EXECUTE FUNCTION desk.notify_trace();

-- Row-level security on every tenant table.
DO $$
DECLARE rel text;
BEGIN
    FOREACH rel IN ARRAY ARRAY[
        'app_user','membership','session','setup_token','account','account_writer_lease',
        'broker_connection','workspace_preferences','activity','mandate','mandate_version',
        'mandate_allocation','model_provider','prompt_version','model_profile_version',
        'workflow_run','run_display_seq','run_clock','node_result','candidate_score',
        'usage_budget','usage_reservation','usage_attempt','research_ticket','decision',
        'approval','idempotency_record','order_intent','risk_reservation','outbox',
        'dispatch_attempt','pause_event','execution','inbox','journal_transaction','posting',
        'lot','lot_match','position_episode','reconciliation_break','broker_cursor',
        'trace_event','projection_watermark','receipt_revision','charge_allocation',
        'evaluation','evaluation_variant'] LOOP
        EXECUTE format('ALTER TABLE desk.%I ENABLE ROW LEVEL SECURITY', rel);
        EXECUTE format('ALTER TABLE desk.%I FORCE ROW LEVEL SECURITY', rel);
        EXECUTE format('CREATE POLICY tenant_scope ON desk.%I
            USING (tenant_id = desk.current_tenant())
            WITH CHECK (tenant_id = desk.current_tenant())', rel);
    END LOOP;
END $$;

-- Session/setup lookups happen before a tenant is known: narrow definer functions.
CREATE FUNCTION desk.resolve_session(p_token_sha256 text)
RETURNS TABLE (tenant_id uuid, user_id uuid, scopes text[], expires_at timestamptz)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = desk, pg_temp AS $$
    SELECT s.tenant_id, s.user_id, s.scopes, s.expires_at FROM desk.session s
     WHERE s.token_sha256 = p_token_sha256 AND s.revoked_at IS NULL AND s.expires_at > now()
$$;
CREATE FUNCTION desk.consume_setup_token(p_token_sha256 text)
RETURNS TABLE (tenant_id uuid, user_id uuid)
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = desk, pg_temp AS $$
    UPDATE desk.setup_token t SET used_at = now()
     WHERE t.token_sha256 = p_token_sha256 AND t.used_at IS NULL AND t.expires_at > now()
    RETURNING t.tenant_id, t.user_id
$$;

-- Grants (least privilege). No role receives DELETE on money/audit tables.
REVOKE ALL ON ALL FUNCTIONS IN SCHEMA desk FROM PUBLIC;
GRANT USAGE ON SCHEMA desk TO desk_api, desk_worker, desk_research;
GRANT EXECUTE ON FUNCTION desk.current_tenant() TO desk_api, desk_worker, desk_research;
GRANT EXECUTE ON FUNCTION desk.resolve_session(text), desk.consume_setup_token(text) TO desk_api;
GRANT EXECUTE ON FUNCTION desk.tenants_with_pending_work() TO desk_worker;
GRANT EXECUTE ON FUNCTION desk.reserve_entry(uuid,uuid,desk.environment,bigint,uuid,text,text,text,text,bigint,numeric,numeric,timestamptz,uuid,uuid,uuid,text) TO desk_api, desk_worker;

GRANT SELECT ON ALL TABLES IN SCHEMA desk TO desk_api, desk_worker;
GRANT INSERT, UPDATE ON ALL TABLES IN SCHEMA desk TO desk_api, desk_worker;
GRANT DELETE ON desk.session, desk.idempotency_record TO desk_api;
GRANT USAGE ON ALL SEQUENCES IN SCHEMA desk TO desk_api, desk_worker;
-- Registry and market tables are read-only for app roles (seeded by the migrator).
REVOKE INSERT, UPDATE ON desk.strategy_version, desk.evidence_item, desk.mark FROM desk_api, desk_worker;
-- Append-only audit and ledger tables: no UPDATE for app roles (corrections are new rows / reversal journals).
REVOKE UPDATE ON desk.activity, desk.trace_event, desk.pause_event, desk.journal_transaction, desk.posting, desk.lot_match FROM desk_api, desk_worker;
-- desk.research_job is intentionally NOT under RLS: it is the cross-tenant service queue leased by the research
-- worker (SKIP LOCKED across tenants). It carries tenant_id; every effect of a job goes through /internal/v1,
-- where the tenant comes from the job row (X-Desk-Tenant) and RLS applies to all other tables.

-- Research worker: job queue + its own LangGraph schema only. No money, no account tables.
GRANT SELECT, UPDATE ON desk.research_job TO desk_research;
GRANT USAGE, CREATE ON SCHEMA research TO desk_research;
