-- Agent Trading Desk: reference DDL (contract). PostgreSQL 16.
-- Wave 0 splits this file at every "-- @migration <file>" marker into
-- db/migrations/<file> (sqlx format: <version>_<name>.sql), byte-for-byte.
-- Wave 1 tasks MUST NOT change the schema. A schema problem is reported to the
-- lead; Wave 2 integration owns any additive migration 007+.
--
-- Conventions
--   * All money is numeric(24,8) and finite; quantities are bigint whole shares.
--   * Every private row carries tenant_id; RLS + FORCE on every tenant table.
--   * Roles desk_api, desk_worker, desk_research are created BEFORE migrations
--     (scripts/dev-db.sh locally, `deskctl migrate --bootstrap-roles` in Compose).
--     They are LOGIN, NOSUPERUSER, NOBYPASSRLS and never own objects.
--   * The migration owner (db_admin / local superuser) owns every object.
--   * The appendix reference slice (docs/requirements/appendix/core.sql) is kept
--     verbatim in db/reference/core.sql and tested separately in a scratch DB.
--     The tables below generalise it (entry_intent -> order_intent, fill ->
--     execution) and keep its constraints, RLS shape and reserve_entry semantics.

-- @migration 0001_identity.sql
CREATE SCHEMA IF NOT EXISTS desk;
CREATE SCHEMA IF NOT EXISTS research;   -- LangGraph checkpointer tables live here
CREATE TYPE desk.environment AS ENUM ('paper', 'live');

CREATE FUNCTION desk.current_tenant() RETURNS uuid
LANGUAGE sql STABLE AS $$
    SELECT NULLIF(current_setting('desk.tenant_id', true), '')::uuid
$$;

CREATE TABLE desk.tenant (
    tenant_id uuid PRIMARY KEY,
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 120),
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE desk.app_user (
    tenant_id uuid NOT NULL REFERENCES desk.tenant,
    user_id uuid NOT NULL,
    display_name text NOT NULL,
    initials text NOT NULL CHECK (length(initials) BETWEEN 1 AND 3),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, user_id)
);

CREATE TABLE desk.membership (
    tenant_id uuid NOT NULL,
    user_id uuid NOT NULL,
    role text NOT NULL CHECK (role IN ('owner','approver','researcher','operator','developer','viewer')),
    scopes text[] NOT NULL,
    PRIMARY KEY (tenant_id, user_id),
    FOREIGN KEY (tenant_id, user_id) REFERENCES desk.app_user
);

-- Opaque session tokens are stored only as sha256 hex.
CREATE TABLE desk.session (
    token_sha256 text PRIMARY KEY,
    tenant_id uuid NOT NULL,
    user_id uuid NOT NULL,
    scopes text[] NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    FOREIGN KEY (tenant_id, user_id) REFERENCES desk.app_user
);

CREATE TABLE desk.setup_token (
    token_sha256 text PRIMARY KEY,
    tenant_id uuid NOT NULL,
    user_id uuid NOT NULL,
    expires_at timestamptz NOT NULL,
    used_at timestamptz,
    FOREIGN KEY (tenant_id, user_id) REFERENCES desk.app_user
);

-- Generalises appendix desk.account. cash = available_usd + reserved_usd.
CREATE TABLE desk.account (
    tenant_id uuid NOT NULL REFERENCES desk.tenant,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    display_name text NOT NULL,
    account_kind text NOT NULL DEFAULT 'standard' CHECK (account_kind IN ('standard','evaluation')),
    writer_epoch bigint NOT NULL CHECK (writer_epoch > 0),
    available_usd numeric(24,8) NOT NULL CHECK (available_usd >= 0 AND available_usd < 'Infinity'::numeric),
    reserved_usd numeric(24,8) NOT NULL DEFAULT 0 CHECK (reserved_usd >= 0 AND reserved_usd < 'Infinity'::numeric),
    opening_cash_usd numeric(24,8) NOT NULL CHECK (opening_cash_usd >= 0),
    entry_enabled boolean NOT NULL DEFAULT false,
    paused boolean NOT NULL DEFAULT false,
    pause_epoch bigint NOT NULL DEFAULT 0 CHECK (pause_epoch >= 0),
    egress_enabled boolean NOT NULL DEFAULT true,   -- false after restore until reconcile + operator confirm
    live_disabled_reason text,                      -- non-null for every live account in this release
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, account_id, environment),
    CHECK (environment = 'paper' OR (entry_enabled = false AND live_disabled_reason IS NOT NULL))
);

CREATE TABLE desk.account_writer_lease (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    writer_epoch bigint NOT NULL CHECK (writer_epoch > 0),
    owner_id text NOT NULL,
    lease_expires_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, account_id, environment),
    FOREIGN KEY (tenant_id, account_id, environment) REFERENCES desk.account
);

-- broker: simulator | alpaca | robinhood_mcp. Physical account uniqueness is global
-- (duplicate onboarding detection) even though rows are tenant-scoped.
CREATE TABLE desk.broker_connection (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    broker text NOT NULL CHECK (broker IN ('simulator','alpaca','robinhood_mcp')),
    display_name text NOT NULL,
    external_account_ref text NOT NULL,
    alias text,
    credential_ref text CHECK (credential_ref IS NULL OR credential_ref LIKE 'vault:%' OR credential_ref = 'fixture'),
    endpoint text,
    support_status text NOT NULL CHECK (support_status IN ('draft','proposed','paper_tested','live_certified','degraded','withdrawn')),
    config jsonb NOT NULL DEFAULT '{}'::jsonb,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, connection_id),
    UNIQUE (broker, environment, external_account_ref),
    FOREIGN KEY (tenant_id, account_id, environment) REFERENCES desk.account
);

CREATE TABLE desk.workspace_preferences (
    tenant_id uuid PRIMARY KEY REFERENCES desk.tenant,
    workspace_name text NOT NULL CHECK (length(workspace_name) BETWEEN 1 AND 50),
    timezone text NOT NULL CHECK (timezone IN ('UTC','America/New_York','Europe/London','Asia/Kolkata')),
    density text NOT NULL CHECK (density IN ('Comfortable','Compact')),
    show_exposure_alerts boolean NOT NULL DEFAULT true,
    watchlist text[] NOT NULL DEFAULT '{}',
    updated_at timestamptz NOT NULL DEFAULT now()
);

-- Activity log (prototype "Activity log" screen). kind is the prototype category.
CREATE TABLE desk.activity (
    tenant_id uuid NOT NULL REFERENCES desk.tenant,
    activity_id bigint GENERATED ALWAYS AS IDENTITY,
    occurred_at timestamptz NOT NULL,
    kind text NOT NULL CHECK (kind IN ('Workspace','Research','Execution','Paper trace','Risk','Harness','Provider','Broker')),
    message text NOT NULL,
    actor text NOT NULL DEFAULT 'system',
    environment desk.environment,
    PRIMARY KEY (tenant_id, activity_id)
);
CREATE INDEX activity_by_time ON desk.activity (tenant_id, occurred_at DESC, activity_id DESC);

-- @migration 0002_research_config.sql
-- Global registry (not tenant-scoped; read-only to app roles).
CREATE TABLE desk.strategy_version (
    strategy_version_id text PRIMARY KEY CHECK (strategy_version_id ~ '^[a-z0-9-]+@[0-9]+$'),
    strategy_uuid uuid NOT NULL,
    name text NOT NULL,                 -- prototype display name, e.g. 'Event continuation'
    version int NOT NULL CHECK (version > 0),
    semver text NOT NULL,
    content_digest text NOT NULL CHECK (content_digest LIKE 'sha256:%'),
    manifest jsonb NOT NULL,
    status text NOT NULL CHECK (status IN ('draft','backtest','holdout','shadow','forward_paper','canary','approved','quarantined')),
    horizon text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (strategy_uuid, version)
);

CREATE TABLE desk.mandate (
    tenant_id uuid NOT NULL,
    mandate_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    current_revision int NOT NULL CHECK (current_revision > 0),
    active_revision int,
    paused boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, mandate_id),
    FOREIGN KEY (tenant_id, account_id, environment) REFERENCES desk.account
);

-- Immutable revisions. policy holds every chapter-7 control (schema: MandatePolicy in OpenAPI).
CREATE TABLE desk.mandate_version (
    tenant_id uuid NOT NULL,
    mandate_id uuid NOT NULL,
    revision int NOT NULL CHECK (revision > 0),
    status text NOT NULL CHECK (status IN ('draft','active','superseded')),
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 72),
    capital_usd numeric(24,8) NOT NULL CHECK (capital_usd > 0),
    planned_loss_usd numeric(24,8) NOT NULL CHECK (planned_loss_usd > 0),
    stress_limit_usd numeric(24,8) NOT NULL CHECK (stress_limit_usd > 0),
    daily_loss_usd numeric(24,8) NOT NULL CHECK (daily_loss_usd > 0),
    daily_model_budget_usd numeric(24,8) NOT NULL CHECK (daily_model_budget_usd > 0),
    authority text NOT NULL CHECK (authority IN ('review','auto_paper','research_only')),
    strategy_version_ids text[] NOT NULL,
    policy jsonb NOT NULL,
    policy_digest text NOT NULL CHECK (policy_digest LIKE 'sha256:%'),
    reason text,
    created_by uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    activated_at timestamptz,
    PRIMARY KEY (tenant_id, mandate_id, revision),
    FOREIGN KEY (tenant_id, mandate_id) REFERENCES desk.mandate,
    CHECK (planned_loss_usd <= stress_limit_usd AND planned_loss_usd <= daily_loss_usd AND stress_limit_usd <= capital_usd)
);

-- Mandate-level cash allocation (sum of reservations bounded per mandate and per account).
CREATE TABLE desk.mandate_allocation (
    tenant_id uuid NOT NULL,
    mandate_id uuid NOT NULL,
    available_usd numeric(24,8) NOT NULL CHECK (available_usd >= 0 AND available_usd < 'Infinity'::numeric),
    reserved_usd numeric(24,8) NOT NULL DEFAULT 0 CHECK (reserved_usd >= 0 AND reserved_usd < 'Infinity'::numeric),
    PRIMARY KEY (tenant_id, mandate_id),
    FOREIGN KEY (tenant_id, mandate_id) REFERENCES desk.mandate
);

CREATE TABLE desk.model_provider (
    tenant_id uuid NOT NULL,
    provider_id uuid NOT NULL,
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 70),
    provider_type text NOT NULL CHECK (provider_type IN ('openai','anthropic','google','openrouter','ollama','groq','custom')),
    endpoint text NOT NULL,
    models text[] NOT NULL CHECK (cardinality(models) > 0),
    credential_method text NOT NULL CHECK (credential_method IN ('fixture','session','vault','none')),
    credential_ref text CHECK (credential_ref IS NULL OR credential_ref LIKE 'vault:%'),
    verified boolean NOT NULL DEFAULT false,
    verified_at timestamptz,
    sort_order int NOT NULL DEFAULT 0,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, provider_id),
    CHECK ((credential_method = 'vault') = (credential_ref IS NOT NULL))
);

CREATE TABLE desk.prompt_version (
    tenant_id uuid NOT NULL,
    prompt_id text NOT NULL,
    version int NOT NULL CHECK (version > 0),
    body text NOT NULL CHECK (length(body) <= 3500),
    output_schema_ref text NOT NULL,
    owner text NOT NULL,
    allowed_tools text[] NOT NULL,
    digest text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, prompt_id, version)
);

-- One row per revision; at most one draft per profile (partial unique index).
CREATE TABLE desk.model_profile_version (
    tenant_id uuid NOT NULL,
    profile_id text NOT NULL CHECK (profile_id ~ '^(paper|live)\.[a-z_]+$'),
    revision int NOT NULL CHECK (revision > 0),
    role text NOT NULL CHECK (role IN ('coordinator','news_analyst','technical_analyst','quant_researcher','strategy_selector','challenger','portfolio_planner','position_monitor','outcome_reviewer')),
    environment desk.environment NOT NULL,
    status text NOT NULL CHECK (status IN ('draft','published','superseded')),
    provider_id uuid NOT NULL,
    model text NOT NULL,
    reasoning jsonb NOT NULL,            -- {"kind":"effort|adaptive|tokens|toggle|none","value":"default|low|..|<int>"}
    max_output_tokens int NOT NULL CHECK (max_output_tokens BETWEEN 64 AND 65536),
    max_cost_call_usd numeric(24,8) NOT NULL CHECK (max_cost_call_usd > 0),
    max_day_usd numeric(24,8) NOT NULL CHECK (max_day_usd >= max_cost_call_usd),
    timeout_s int NOT NULL CHECK (timeout_s BETWEEN 1 AND 180),
    fallback_provider_id uuid,
    tools text[] NOT NULL CHECK (cardinality(tools) > 0),
    prompt_body text NOT NULL CHECK (length(prompt_body) BETWEEN 1 AND 3500),
    research_rounds int NOT NULL DEFAULT 2 CHECK (research_rounds BETWEEN 1 AND 8),
    retry_limit int NOT NULL DEFAULT 1 CHECK (retry_limit BETWEEN 0 AND 4),
    context_tokens int NOT NULL DEFAULT 8192 CHECK (context_tokens BETWEEN 512 AND 262144),
    memory_scope text NOT NULL DEFAULT 'Run and mandate' CHECK (memory_scope IN ('Run evidence','Run and mandate','Run, mandate and approved episodes')),
    digest text NOT NULL,
    tested_digest text,                  -- digest of the draft that last passed POST .../test
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, profile_id, revision),
    FOREIGN KEY (tenant_id, provider_id) REFERENCES desk.model_provider
);
CREATE UNIQUE INDEX model_profile_one_draft ON desk.model_profile_version (tenant_id, profile_id) WHERE status = 'draft';
CREATE UNIQUE INDEX model_profile_one_published ON desk.model_profile_version (tenant_id, profile_id) WHERE status = 'published';

-- @migration 0003_market_research.sql
-- Global, rights-tagged market data (fixture sessions are synthetic).
CREATE TABLE desk.snapshot (
    snapshot_id text PRIMARY KEY,
    session_id text NOT NULL,
    as_of timestamptz NOT NULL,
    manifest jsonb NOT NULL,
    digest text NOT NULL UNIQUE CHECK (digest LIKE 'sha256:%'),
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE desk.evidence_item (
    evidence_id text NOT NULL,
    revision int NOT NULL CHECK (revision > 0),
    session_id text NOT NULL,
    document_id text NOT NULL,
    publisher text NOT NULL,
    published_at timestamptz NOT NULL,
    known_at timestamptz NOT NULL,       -- knowledge time: first seen by the desk
    instrument_id text,
    headline text NOT NULL,
    fingerprint text NOT NULL,
    syndicated_of text,                  -- original document_id when this is a syndicated copy
    rights_tag text NOT NULL,
    replay_complete boolean NOT NULL DEFAULT true,
    payload jsonb NOT NULL DEFAULT '{}'::jsonb,
    PRIMARY KEY (evidence_id, revision)
);
CREATE INDEX evidence_by_knowledge ON desk.evidence_item (session_id, instrument_id, known_at);

CREATE TABLE desk.feature_window (
    snapshot_id text NOT NULL REFERENCES desk.snapshot,
    instrument_id text NOT NULL,
    feature_version text NOT NULL,
    window_end timestamptz NOT NULL,
    lookback_bars int NOT NULL,
    warmup_ok boolean NOT NULL,
    quality_flags text[] NOT NULL DEFAULT '{}',
    feature_values jsonb NOT NULL,
    PRIMARY KEY (snapshot_id, instrument_id, feature_version)
);

CREATE TABLE desk.workflow_run (
    tenant_id uuid NOT NULL,
    run_id uuid NOT NULL,
    display_id text NOT NULL CHECK (display_id ~ '^R-[0-9]+$'),
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    mandate_id uuid NOT NULL,
    mandate_revision int NOT NULL,
    variant text NOT NULL CHECK (variant IN ('baseline','news_analyst','full_team')),
    fixture text NOT NULL CHECK (fixture IN ('earnings-session','wide-spread-session')),
    trigger text NOT NULL,
    seed bigint NOT NULL DEFAULT 42,
    snapshot_id text REFERENCES desk.snapshot,
    graph_revision text NOT NULL DEFAULT 'desk-graph@1',
    status text NOT NULL CHECK (status IN ('Researching','Review ready','Accepted','Partial fill','Open','Exiting','Closed','Declined','Abstained')),
    reason text,
    terminal_reason_code text,
    profile_pins jsonb NOT NULL,         -- [{role, profile_id, revision, provider_type, model}] x9
    last_seq bigint NOT NULL DEFAULT 0,  -- per-run trace sequence allocator (row lock serialises)
    idempotency_key text NOT NULL,
    request_hash text NOT NULL,
    evaluation_id uuid,
    created_at timestamptz NOT NULL,     -- sim time for fixture runs
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, run_id),
    UNIQUE (tenant_id, display_id),
    UNIQUE (tenant_id, idempotency_key),
    FOREIGN KEY (tenant_id, mandate_id) REFERENCES desk.mandate,
    FOREIGN KEY (tenant_id, account_id, environment) REFERENCES desk.account
);
CREATE INDEX workflow_run_by_account ON desk.workflow_run (tenant_id, account_id, environment, created_at DESC);

CREATE TABLE desk.run_display_seq (
    tenant_id uuid PRIMARY KEY,
    next_number bigint NOT NULL DEFAULT 1042
);

-- Simulated session clock. bar i <=> session_start + i minutes.
-- pace_mode: stream (pace_ms/speed per bar) | instant | seed (instant until awaiting approval, then stream)
CREATE TABLE desk.run_clock (
    tenant_id uuid NOT NULL,
    run_id uuid NOT NULL,
    clock_kind text NOT NULL CHECK (clock_kind IN ('simulated','wall')),
    session_start timestamptz NOT NULL,
    bar int NOT NULL DEFAULT 0 CHECK (bar BETWEEN 0 AND 23),
    last_bar int NOT NULL DEFAULT 23,
    pace_mode text NOT NULL CHECK (pace_mode IN ('stream','instant','seed')),
    pace_ms int NOT NULL DEFAULT 1800 CHECK (pace_ms >= 0),
    speed int NOT NULL DEFAULT 1 CHECK (speed IN (1,2,4)),
    paused boolean NOT NULL DEFAULT false,      -- user pause (sim only)
    awaiting text CHECK (awaiting IN ('decision','approval')),
    terminal boolean NOT NULL DEFAULT false,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, run_id),
    FOREIGN KEY (tenant_id, run_id) REFERENCES desk.workflow_run
);

-- Durable research job queue (leased by the Python worker with FOR UPDATE SKIP LOCKED).
-- Not RLS-protected: contains only ids and kinds; payloads never carry secrets.
CREATE TABLE desk.research_job (
    job_id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    tenant_id uuid NOT NULL,
    run_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('run.start','run.resume','run.watch','run.review')),
    dedupe_key text NOT NULL,
    payload jsonb NOT NULL DEFAULT '{}'::jsonb,
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','leased','done','failed','dead')),
    lease_owner text,
    lease_epoch bigint NOT NULL DEFAULT 0,
    lease_expires_at timestamptz,
    attempts int NOT NULL DEFAULT 0,
    next_attempt_at timestamptz NOT NULL DEFAULT now(),
    last_error text,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (tenant_id, run_id, kind, dedupe_key)
);
CREATE INDEX research_job_pending ON desk.research_job (next_attempt_at) WHERE status IN ('pending','leased');

CREATE TABLE desk.node_result (
    tenant_id uuid NOT NULL,
    run_id uuid NOT NULL,
    node_id text NOT NULL,
    logical_invocation text NOT NULL,
    attempt int NOT NULL CHECK (attempt > 0),
    parent_ids text[] NOT NULL DEFAULT '{}',
    input_hash text NOT NULL,
    result_ref jsonb NOT NULL,
    lease_epoch bigint NOT NULL,
    deadline timestamptz,
    reserved_cost_usd numeric(24,8) NOT NULL DEFAULT 0,
    actual_cost_usd numeric(24,8),
    status text NOT NULL CHECK (status IN ('accepted','rejected','expired')),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, run_id, node_id, logical_invocation),
    FOREIGN KEY (tenant_id, run_id) REFERENCES desk.workflow_run
);

CREATE TABLE desk.candidate_score (
    tenant_id uuid NOT NULL,
    run_id uuid NOT NULL,
    instrument_id text NOT NULL,
    strategy_version_id text NOT NULL REFERENCES desk.strategy_version,
    candidate_rank int NOT NULL,         -- rank of the instrument (by best eligible pair)
    pair_rank int NOT NULL,              -- rank of the strategy within the instrument
    symbol text NOT NULL,
    instrument_name text NOT NULL,
    ev_net_usd numeric(24,8),
    lower_bound_usd numeric(24,8),
    es95_usd numeric(24,8),
    reserved_capital_usd numeric(24,8),
    lambda numeric(10,6),
    score_bp numeric(12,4),
    state text NOT NULL CHECK (state IN ('Eligible','Skipped')),
    rejection_code text,
    why text NOT NULL,
    horizon text NOT NULL,
    inputs jsonb NOT NULL,               -- feature values, spread_bp, quote age, units
    as_of timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, run_id, instrument_id, strategy_version_id),
    FOREIGN KEY (tenant_id, run_id) REFERENCES desk.workflow_run
);

CREATE TABLE desk.usage_budget (
    tenant_id uuid NOT NULL,
    scope text NOT NULL CHECK (scope IN ('run','day')),
    scope_key text NOT NULL,             -- run_id or 'YYYY-MM-DD|<mandate_id>'
    limit_usd numeric(24,8) NOT NULL CHECK (limit_usd >= 0),
    settled_usd numeric(24,8) NOT NULL DEFAULT 0 CHECK (settled_usd >= 0),
    reserved_usd numeric(24,8) NOT NULL DEFAULT 0 CHECK (reserved_usd >= 0),
    PRIMARY KEY (tenant_id, scope, scope_key),
    CHECK (settled_usd + reserved_usd <= limit_usd)
);

CREATE TABLE desk.usage_reservation (
    tenant_id uuid NOT NULL,
    reservation_id uuid NOT NULL,
    run_id uuid NOT NULL,
    role text NOT NULL,
    logical_invocation text NOT NULL,
    max_cost_usd numeric(24,8) NOT NULL CHECK (max_cost_usd >= 0),
    state text NOT NULL CHECK (state IN ('held','settled','released','pending_reconciliation')),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, reservation_id),
    UNIQUE (tenant_id, run_id, logical_invocation),
    FOREIGN KEY (tenant_id, run_id) REFERENCES desk.workflow_run
);

CREATE TABLE desk.usage_attempt (
    tenant_id uuid NOT NULL,
    attempt_id uuid NOT NULL,
    run_id uuid NOT NULL,
    reservation_id uuid NOT NULL,
    role text NOT NULL,
    logical_invocation text NOT NULL,
    attempt_no int NOT NULL CHECK (attempt_no > 0),
    provider_type text NOT NULL,
    route text NOT NULL,
    requested_model text NOT NULL,
    resolved_model text,
    provider_request_id text,
    profile_id text NOT NULL,
    profile_revision int NOT NULL,
    prompt_digest text NOT NULL,
    context_digest text,
    included_source_ids text[] NOT NULL DEFAULT '{}',
    excluded_source_ids text[] NOT NULL DEFAULT '{}',
    requested_at timestamptz NOT NULL,
    completed_at timestamptz,
    finality text NOT NULL CHECK (finality IN ('in_flight','final','pending','failed_unbilled')),
    raw_usage jsonb,
    uncached_input_tokens bigint,
    cached_input_tokens bigint,
    cache_write_tokens bigint,
    output_tokens bigint,                -- includes reasoning when reasoning_billing = 'subset'
    reasoning_tokens bigint,
    reasoning_billing text CHECK (reasoning_billing IN ('subset','separate','none')),
    tool_charges_usd numeric(24,8) NOT NULL DEFAULT 0,
    estimated_cost_usd numeric(24,8),
    reported_cost_usd numeric(24,8),
    price_table_version text,
    pricing_sku text,
    billed_currency char(3) NOT NULL DEFAULT 'USD',
    payer text NOT NULL DEFAULT 'workspace',
    invoice_state text NOT NULL DEFAULT 'estimated' CHECK (invoice_state IN ('estimated','reported','invoiced','reconciled')),
    is_fixture boolean NOT NULL DEFAULT false,
    PRIMARY KEY (tenant_id, attempt_id),
    UNIQUE (tenant_id, run_id, logical_invocation, attempt_no),
    FOREIGN KEY (tenant_id, reservation_id) REFERENCES desk.usage_reservation
);
CREATE INDEX usage_attempt_by_run ON desk.usage_attempt (tenant_id, run_id);

CREATE TABLE desk.research_ticket (
    tenant_id uuid NOT NULL,
    ticket_id uuid NOT NULL,
    run_id uuid NOT NULL,
    hypothesis text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, ticket_id)
);

-- @migration 0004_decisions_commands.sql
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

-- @migration 0005_books_reconciliation.sql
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

-- @migration 0006_experience_billing.sql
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
-- @migration 0007_revocation_and_health.sql
-- Additive (Wave 2 integration).
-- A model profile revision can be revoked: a run pinned to it may no longer reserve model spend.
ALTER TABLE desk.model_profile_version DROP CONSTRAINT model_profile_version_status_check;
ALTER TABLE desk.model_profile_version ADD CONSTRAINT model_profile_version_status_check
    CHECK (status IN ('draft','published','superseded','revoked'));
-- Health verifies the applied schema version instead of reporting the embedded one.
GRANT SELECT ON public._sqlx_migrations TO desk_api;
-- @migration 0008_fix_wave.sql
-- Reserved for the 2026-11-30 fix wave; v2 starts at 0009.

-- Least privilege: market snapshots, feature windows and the tenant row are immutable for app roles.
-- Tenants are seeded by the migrator. desk_api and desk_worker still insert snapshots; desk_worker
-- keeps INSERT on feature_window and tenant.
REVOKE UPDATE ON desk.snapshot, desk.feature_window, desk.tenant FROM desk_api, desk_worker;
REVOKE INSERT ON desk.feature_window, desk.tenant FROM desk_api, desk_worker;

-- desk.research_job: desk_api and desk_worker keep SELECT and INSERT (run.start in research.rs,
-- run.resume in decisions.rs, run.watch / run.review in positions.rs, model.check from desk_api).
-- Their only UPDATE is next_attempt_at, used by these statements in positions.rs:
--   UPDATE desk.research_job SET next_attempt_at = now()      ... (release_watch)
--   UPDATE desk.research_job SET next_attempt_at = 'infinity' ... (park run.watch until review)
-- Leasing and completion belong to desk_research, whose grant is unchanged.
REVOKE UPDATE ON desk.research_job FROM desk_api, desk_worker;
GRANT UPDATE (next_attempt_at) ON desk.research_job TO desk_api, desk_worker;

ALTER TABLE desk.research_job DROP CONSTRAINT IF EXISTS research_job_kind_check;
ALTER TABLE desk.research_job ADD CONSTRAINT research_job_kind_check
    CHECK (kind IN ('run.start','run.resume','run.watch','run.review','model.check'));

ALTER TABLE desk.model_provider
    ADD COLUMN IF NOT EXISTS disabled_at timestamptz,
    ADD COLUMN IF NOT EXISTS disabled_reason text;

ALTER TABLE desk.account_writer_lease ADD COLUMN IF NOT EXISTS gateway text
    CHECK (gateway IS NULL OR gateway IN ('simulator','alpaca_paper','robinhood_mcp'));

ALTER TABLE desk.reconciliation_break ADD COLUMN IF NOT EXISTS resolved_by uuid;

-- Provider probes and metered draft tests run by the research worker; desk_api stores the result.
CREATE TABLE IF NOT EXISTS desk.model_check (
    tenant_id uuid NOT NULL,
    check_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('provider_probe','profile_test')),
    provider_id uuid NOT NULL,
    profile_id uuid,
    draft_digest text,
    status text NOT NULL DEFAULT 'queued' CHECK (status IN ('queued','passed','failed')),
    spend_limit_usd numeric(24,8) NOT NULL DEFAULT 0,
    cost_usd numeric(24,8) NOT NULL DEFAULT 0,
    detail jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    PRIMARY KEY (tenant_id, check_id)
);
ALTER TABLE desk.model_check ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.model_check FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.model_check;
CREATE POLICY tenant_scope ON desk.model_check
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());
GRANT SELECT, INSERT, UPDATE ON desk.model_check TO desk_api;

-- Current loss-breaker state per mandate. State, not an append-only log. A set *latched_at stays
-- until an authorised reset clears it; reset_at and reset_by record the last reset.
CREATE TABLE IF NOT EXISTS desk.mandate_risk_state (
    tenant_id uuid NOT NULL,
    mandate_id uuid NOT NULL,
    latched_at timestamptz,
    latch_reason text,
    drawdown_latched_at timestamptz,
    high_water_mark numeric(24,8) NOT NULL DEFAULT 0,
    consecutive_losses int NOT NULL DEFAULT 0,
    cooldown_latched_at timestamptz,
    reset_at timestamptz,
    reset_by uuid,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, mandate_id)
);
ALTER TABLE desk.mandate_risk_state ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.mandate_risk_state FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.mandate_risk_state;
CREATE POLICY tenant_scope ON desk.mandate_risk_state
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());
GRANT SELECT, INSERT, UPDATE ON desk.mandate_risk_state TO desk_api, desk_worker;

-- Cross-tenant lookup for the account worker's Alpaca paper binding: ids and the venue reference
-- only. Owner-defined, so it relies on the migration owner bypassing RLS, like
-- desk.tenants_with_pending_work().
CREATE OR REPLACE FUNCTION desk.alpaca_paper_bindings()
RETURNS TABLE (tenant_id uuid, account_id uuid, external_account_ref text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = desk, pg_temp AS $$
    SELECT c.tenant_id, c.account_id, c.external_account_ref FROM desk.broker_connection c
     WHERE c.broker = 'alpaca' AND c.environment = 'paper' AND c.support_status <> 'withdrawn'
$$;
REVOKE ALL ON FUNCTION desk.alpaca_paper_bindings() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION desk.alpaca_paper_bindings() TO desk_worker;
-- @migration 0009_live_access.sql
-- 0009: live access (task BE-LIVE). Live orders are gated, not banned.
--
-- A live account may take new risk only after a human completed the five live-access steps and
-- typed GO LIVE. The database enforces what it can see:
--   * desk.account: entry_enabled on a live row needs live_unlocked_at and no disabled reason
--     (row-local CHECK), and a trigger refuses to turn it on unless the account's live_access row
--     is unlocked, unrevoked, unexpired (at the transaction's now()), has valid limits and an
--     Alpaca live connection.
--   * Order intents for alpaca_live go to live accounts only, and alpaca_paper to paper only.
-- What the database cannot see: the operator flag DESK_LIVE_TRADING (per process), and the
-- passage of time after unlock (nothing fires at expiry, so entry_enabled can outlive the
-- authority). T1 and the account worker re-check both with the wall clock on every order. The
-- trigger reads the database clock (now()); the gate takes the application's wall clock as a
-- parameter.

ALTER TABLE desk.account ADD COLUMN IF NOT EXISTS live_unlocked_at timestamptz;

-- Replaces 0001's unnamed CHECK (read from pg_constraint as account_check).
ALTER TABLE desk.account DROP CONSTRAINT IF EXISTS account_check;
ALTER TABLE desk.account DROP CONSTRAINT IF EXISTS account_live_entry_check;
ALTER TABLE desk.account ADD CONSTRAINT account_live_entry_check CHECK (
    environment = 'paper'
    OR (entry_enabled = false AND live_disabled_reason IS NOT NULL)
    OR (entry_enabled = true AND live_disabled_reason IS NULL AND live_unlocked_at IS NOT NULL)
);

-- One row per live account: the state of its five steps.
CREATE TABLE IF NOT EXISTS desk.live_access (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL DEFAULT 'live' CHECK (environment = 'live'),
    -- Step 1.
    connection_id uuid,
    broker_saved_at timestamptz,
    -- Step 3.
    capital_usd numeric(24,8),
    planned_loss_usd numeric(24,8),
    stress_limit_usd numeric(24,8),
    daily_loss_usd numeric(24,8),
    limits_saved_at timestamptz,
    -- Step 4. Wall clock.
    authority text CHECK (authority IS NULL OR authority IN ('review','auto')),
    expiry_choice text CHECK (expiry_choice IS NULL OR expiry_choice IN ('session','7d','30d')),
    authority_expires_at timestamptz,
    -- Step 5.
    unlocked_at timestamptz,
    unlocked_by uuid,
    opening_cash_usd numeric(24,8) CHECK (opening_cash_usd IS NULL OR opening_cash_usd >= 0),
    revoked_at timestamptz,
    revoked_by uuid,
    revoke_reason text,
    revision int NOT NULL DEFAULT 1 CHECK (revision > 0),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, account_id),
    FOREIGN KEY (tenant_id, account_id, environment) REFERENCES desk.account,
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection,
    FOREIGN KEY (tenant_id, unlocked_by) REFERENCES desk.app_user,
    FOREIGN KEY (tenant_id, revoked_by) REFERENCES desk.app_user,
    CHECK (
        (capital_usd IS NULL AND planned_loss_usd IS NULL AND stress_limit_usd IS NULL
            AND daily_loss_usd IS NULL AND limits_saved_at IS NULL)
        OR (num_nulls(capital_usd, planned_loss_usd, stress_limit_usd, daily_loss_usd) = 0
            AND planned_loss_usd > 0 AND planned_loss_usd <= stress_limit_usd
            AND stress_limit_usd <= capital_usd AND planned_loss_usd <= daily_loss_usd
            AND capital_usd < 'Infinity'::numeric AND daily_loss_usd < 'Infinity'::numeric
            AND limits_saved_at IS NOT NULL)
    ),
    CHECK ((authority IS NULL) = (authority_expires_at IS NULL)
        AND (authority IS NULL) = (expiry_choice IS NULL)),
    CHECK ((unlocked_at IS NULL) = (unlocked_by IS NULL)),
    CHECK ((revoked_at IS NULL) = (revoked_by IS NULL)),
    -- An unlock needs every earlier step.
    CHECK (unlocked_at IS NULL OR (connection_id IS NOT NULL AND limits_saved_at IS NOT NULL
        AND authority IS NOT NULL))
);
ALTER TABLE desk.live_access ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.live_access FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.live_access;
CREATE POLICY tenant_scope ON desk.live_access
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

-- Append-only audit of every step, unlock, revoke and expiry.
CREATE TABLE IF NOT EXISTS desk.live_access_event (
    tenant_id uuid NOT NULL,
    event_id bigint GENERATED ALWAYS AS IDENTITY,
    account_id uuid NOT NULL,
    step text NOT NULL CHECK (step IN ('broker','limits','authority','unlock','revoke','relock','expire')),
    actor_user_id uuid,
    revision int NOT NULL,
    detail jsonb NOT NULL DEFAULT '{}'::jsonb,
    occurred_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (tenant_id, event_id),
    FOREIGN KEY (tenant_id, account_id) REFERENCES desk.live_access
);
ALTER TABLE desk.live_access_event ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.live_access_event FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.live_access_event;
CREATE POLICY tenant_scope ON desk.live_access_event
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

-- Only the API (human sessions) writes live access. The worker reads it; research gets nothing.
REVOKE ALL ON desk.live_access, desk.live_access_event FROM PUBLIC;
REVOKE ALL ON desk.live_access, desk.live_access_event FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT, UPDATE ON desk.live_access TO desk_api;
GRANT SELECT, INSERT ON desk.live_access_event TO desk_api;
GRANT SELECT ON desk.live_access, desk.live_access_event TO desk_worker;

-- Turning entry on for a live account: the unlock's preconditions, as far as the database can
-- see them. Runs as the caller, so row-level security scopes the lookup to its tenant.
CREATE OR REPLACE FUNCTION desk.live_entry_guard() RETURNS trigger
LANGUAGE plpgsql SET search_path = desk, pg_temp AS $$
BEGIN
    IF NEW.environment = 'live' AND NEW.entry_enabled
       AND (TG_OP = 'INSERT' OR NOT OLD.entry_enabled) THEN
        IF NOT EXISTS (
            SELECT 1 FROM desk.live_access l
              JOIN desk.broker_connection c
                ON c.tenant_id = l.tenant_id AND c.connection_id = l.connection_id
             WHERE l.tenant_id = NEW.tenant_id AND l.account_id = NEW.account_id
               AND l.unlocked_at IS NOT NULL AND l.revoked_at IS NULL
               AND l.limits_saved_at IS NOT NULL
               AND l.authority_expires_at > now()
               AND c.account_id = NEW.account_id AND c.environment = 'live'
               AND c.broker = 'alpaca' AND c.support_status <> 'withdrawn'
        ) THEN
            RAISE EXCEPTION 'live entry requires an unlocked live access'
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;
    RETURN NEW;
END $$;
DROP TRIGGER IF EXISTS account_live_entry_guard ON desk.account;
CREATE TRIGGER account_live_entry_guard
    BEFORE INSERT OR UPDATE OF entry_enabled ON desk.account
    FOR EACH ROW EXECUTE FUNCTION desk.live_entry_guard();

-- The Alpaca live venue.
ALTER TABLE desk.order_intent DROP CONSTRAINT IF EXISTS order_intent_gateway_check;
ALTER TABLE desk.order_intent ADD CONSTRAINT order_intent_gateway_check
    CHECK (gateway IN ('simulator','alpaca_paper','robinhood_mcp','alpaca_live'));
ALTER TABLE desk.order_intent DROP CONSTRAINT IF EXISTS order_intent_gateway_environment_check;
ALTER TABLE desk.order_intent ADD CONSTRAINT order_intent_gateway_environment_check
    CHECK ((gateway = 'alpaca_live') = (environment = 'live'));
ALTER TABLE desk.account_writer_lease DROP CONSTRAINT IF EXISTS account_writer_lease_gateway_check;
ALTER TABLE desk.account_writer_lease ADD CONSTRAINT account_writer_lease_gateway_check
    CHECK (gateway IS NULL OR gateway IN ('simulator','alpaca_paper','robinhood_mcp','alpaca_live'));
ALTER TABLE desk.execution DROP CONSTRAINT IF EXISTS execution_source_check;
ALTER TABLE desk.execution ADD CONSTRAINT execution_source_check
    CHECK (source IN ('simulation','alpaca_paper','robinhood_mcp','alpaca_live'));

-- Cross-tenant lookup for the account worker's Alpaca live binding, mirroring
-- desk.alpaca_paper_bindings(): ids and the venue reference only.
CREATE OR REPLACE FUNCTION desk.alpaca_live_bindings()
RETURNS TABLE (tenant_id uuid, account_id uuid, external_account_ref text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = desk, pg_temp AS $$
    SELECT c.tenant_id, c.account_id, c.external_account_ref FROM desk.broker_connection c
     WHERE c.broker = 'alpaca' AND c.environment = 'live' AND c.support_status <> 'withdrawn'
$$;
REVOKE ALL ON FUNCTION desk.alpaca_live_bindings() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION desk.alpaca_live_bindings() TO desk_worker;
-- @migration 0010_guards_prefs.sql
-- 0010: automatic guards per account, the workspace theme and the live activity kinds
-- (task BE-GUARDS).

-- One row per account that changed a guard; no row means every guard is on. Readers treat a
-- missing row, and any read they cannot complete, as all guards on.
CREATE TABLE IF NOT EXISTS desk.account_guard (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    daily_loss boolean NOT NULL DEFAULT true,
    stale_data boolean NOT NULL DEFAULT true,
    agent_timeout boolean NOT NULL DEFAULT true,
    uncovered boolean NOT NULL DEFAULT true,
    authority_expiry boolean NOT NULL DEFAULT true,
    updated_at timestamptz NOT NULL DEFAULT now(),
    updated_by uuid,
    PRIMARY KEY (tenant_id, account_id),
    FOREIGN KEY (tenant_id, account_id, environment) REFERENCES desk.account,
    FOREIGN KEY (tenant_id, updated_by) REFERENCES desk.app_user,
    -- Switching these off would widen live authority.
    CONSTRAINT account_guard_live_locked
        CHECK (environment = 'paper' OR (stale_data AND uncovered AND authority_expiry))
);
ALTER TABLE desk.account_guard ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.account_guard FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.account_guard;
CREATE POLICY tenant_scope ON desk.account_guard
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());
REVOKE ALL ON desk.account_guard FROM desk_api, desk_worker, desk_research;
-- desk_api: GET/PUT /v1/accounts/{accountId}/guards. desk_worker: reads only (supervisor, T1 for
-- mandate-authorised entries, the research deadline). desk_research: nothing.
GRANT SELECT, INSERT, UPDATE ON desk.account_guard TO desk_api;
GRANT SELECT ON desk.account_guard TO desk_worker;

-- Workspace theme (Settings).
ALTER TABLE desk.workspace_preferences
    ADD COLUMN IF NOT EXISTS theme text NOT NULL DEFAULT 'light';
ALTER TABLE desk.workspace_preferences DROP CONSTRAINT IF EXISTS workspace_preferences_theme_check;
ALTER TABLE desk.workspace_preferences ADD CONSTRAINT workspace_preferences_theme_check
    CHECK (theme IN ('light','dark'));

-- Activity kinds 'Live' and 'Live trace'. Replaces 0001's inline CHECK (named activity_kind_check,
-- read from pg_constraint).
ALTER TABLE desk.activity DROP CONSTRAINT IF EXISTS activity_kind_check;
ALTER TABLE desk.activity ADD CONSTRAINT activity_kind_check
    CHECK (kind IN ('Workspace','Research','Execution','Paper trace','Risk','Harness','Provider',
                    'Broker','Live','Live trace'));
-- @migration 0011_model_routing.sql
-- B4 Model routing: catalog traits, routing presets, and discarding staged profile drafts.
-- The catalog and the presets are global reference data (no tenant column, so no RLS), read-only
-- for app roles like desk.strategy_version. A preset names (provider_type, model); the API resolves
-- it to the tenant's own enabled provider at request time, so no provider id is stored here.
-- Traits and costs are illustrative for the demo catalogue (mock MODEL_META / ROUTE_PRESETS).

CREATE TABLE IF NOT EXISTS desk.model_catalog (
    provider_type text NOT NULL CHECK (provider_type IN ('openai','anthropic','google','openrouter','ollama','groq','custom')),
    model text NOT NULL CHECK (length(model) BETWEEN 1 AND 120),
    tier text NOT NULL CHECK (tier IN ('Deep','Fast','Balanced','Local','Custom')),
    depth smallint NOT NULL CHECK (depth BETWEEN 1 AND 5),
    speed smallint NOT NULL CHECK (speed BETWEEN 1 AND 5),
    cost_per_call_usd numeric(12,4) CHECK (cost_per_call_usd IS NULL OR cost_per_call_usd >= 0),
    illustrative boolean NOT NULL DEFAULT true,
    sort_order int NOT NULL DEFAULT 0,
    PRIMARY KEY (provider_type, model)
);

CREATE TABLE IF NOT EXISTS desk.model_routing_preset (
    preset_key text PRIMARY KEY CHECK (preset_key ~ '^[a-z][a-z0-9_]{0,31}$'),
    label text NOT NULL CHECK (length(label) BETWEEN 1 AND 40),
    description text NOT NULL CHECK (length(description) BETWEEN 1 AND 200),
    illustrative boolean NOT NULL DEFAULT true,
    sort_order int NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS desk.model_routing_preset_assignment (
    preset_key text NOT NULL REFERENCES desk.model_routing_preset ON DELETE CASCADE,
    role text NOT NULL CHECK (role IN ('coordinator','news_analyst','technical_analyst','quant_researcher','strategy_selector','challenger','portfolio_planner','position_monitor','outcome_reviewer')),
    provider_type text NOT NULL CHECK (provider_type IN ('openai','anthropic','google','openrouter','ollama','groq','custom')),
    model text NOT NULL,
    PRIMARY KEY (preset_key, role)
);

INSERT INTO desk.model_catalog (provider_type, model, tier, depth, speed, cost_per_call_usd, sort_order) VALUES
    ('openai',     'openai-reasoning-demo', 'Deep',     5, 2, 0.14, 0),
    ('openai',     'openai-fast-demo',      'Fast',     2, 5, 0.02, 1),
    ('anthropic',  'claude-adaptive-demo',  'Deep',     5, 3, 0.13, 2),
    ('anthropic',  'claude-swift-demo',     'Fast',     3, 5, 0.03, 3),
    ('google',     'gemini-thinking-demo',  'Balanced', 4, 3, 0.07, 4),
    ('google',     'gemini-flash-demo',     'Fast',     2, 5, 0.01, 5),
    ('openrouter', 'router-model-demo',     'Balanced', 3, 3, 0.06, 6),
    ('ollama',     'local-research-demo',   'Local',    2, 3, 0.00, 7),
    ('groq',       'groq-reasoning-demo',   'Fast',     3, 5, 0.02, 8)
ON CONFLICT (provider_type, model) DO NOTHING;

INSERT INTO desk.model_routing_preset (preset_key, label, description, sort_order) VALUES
    ('balanced', 'Balanced',      'The default mix: deep models where judgement matters, quick ones for checks.', 0),
    ('frugal',   'Frugal',        'Fast, low-cost models everywhere. Good for wide scans and replays.', 1),
    ('deep',     'Deep thinkers', 'Maximum reasoning on analysis, challenge and planning. Slower and costlier.', 2)
ON CONFLICT (preset_key) DO NOTHING;

INSERT INTO desk.model_routing_preset_assignment (preset_key, role, provider_type, model) VALUES
    ('balanced', 'coordinator',       'openai',     'openai-reasoning-demo'),
    ('balanced', 'news_analyst',      'anthropic',  'claude-adaptive-demo'),
    ('balanced', 'technical_analyst', 'ollama',     'local-research-demo'),
    ('balanced', 'quant_researcher',  'google',     'gemini-thinking-demo'),
    ('balanced', 'strategy_selector', 'openai',     'openai-reasoning-demo'),
    ('balanced', 'challenger',        'openrouter', 'router-model-demo'),
    ('balanced', 'portfolio_planner', 'openai',     'openai-reasoning-demo'),
    ('balanced', 'position_monitor',  'ollama',     'local-research-demo'),
    ('balanced', 'outcome_reviewer',  'groq',       'groq-reasoning-demo'),
    ('frugal',   'coordinator',       'openai',     'openai-fast-demo'),
    ('frugal',   'news_analyst',      'google',     'gemini-flash-demo'),
    ('frugal',   'technical_analyst', 'groq',       'groq-reasoning-demo'),
    ('frugal',   'quant_researcher',  'google',     'gemini-flash-demo'),
    ('frugal',   'strategy_selector', 'openai',     'openai-fast-demo'),
    ('frugal',   'challenger',        'anthropic',  'claude-swift-demo'),
    ('frugal',   'portfolio_planner', 'openai',     'openai-fast-demo'),
    ('frugal',   'position_monitor',  'groq',       'groq-reasoning-demo'),
    ('frugal',   'outcome_reviewer',  'google',     'gemini-flash-demo'),
    ('deep',     'coordinator',       'openai',     'openai-reasoning-demo'),
    ('deep',     'news_analyst',      'anthropic',  'claude-adaptive-demo'),
    ('deep',     'technical_analyst', 'google',     'gemini-thinking-demo'),
    ('deep',     'quant_researcher',  'openai',     'openai-reasoning-demo'),
    ('deep',     'strategy_selector', 'anthropic',  'claude-adaptive-demo'),
    ('deep',     'challenger',        'anthropic',  'claude-adaptive-demo'),
    ('deep',     'portfolio_planner', 'openai',     'openai-reasoning-demo'),
    ('deep',     'position_monitor',  'google',     'gemini-thinking-demo'),
    ('deep',     'outcome_reviewer',  'anthropic',  'claude-swift-demo')
ON CONFLICT (preset_key, role) DO NOTHING;

-- Reference data: SELECT only for the app roles; the research role gets nothing.
REVOKE ALL ON desk.model_catalog, desk.model_routing_preset, desk.model_routing_preset_assignment
    FROM desk_api, desk_worker, desk_research;
GRANT SELECT ON desk.model_catalog, desk.model_routing_preset, desk.model_routing_preset_assignment
    TO desk_api, desk_worker;

-- "Discard staged" and "a staged value equal to the published one" remove the draft row. Drafts are
-- mutable working copies (upserted in place), not audit rows. desk_api may delete drafts only:
-- the restrictive policy keeps published, superseded and revoked revisions immutable, on top of
-- the permissive tenant_scope policy from 0006.
GRANT DELETE ON desk.model_profile_version TO desk_api;
DROP POLICY IF EXISTS draft_delete_only ON desk.model_profile_version;
CREATE POLICY draft_delete_only ON desk.model_profile_version
    AS RESTRICTIVE FOR DELETE TO desk_api
    USING (status = 'draft');
-- @migration 0013_market_data.sql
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
-- @migration 0014_run_source.sql
-- 0014: where a run's prices, clock and evidence come from (task BE-MARKET).
--
-- 'fixture': a deterministic fixture session (synthetic symbols, simulated clock). Every run that
-- existed before this migration is one. 'market': real venue market data on the wall clock.
-- The live gate refuses a live entry unless the run is 'market'. Set once at run start and never
-- changed: a trigger refuses any update of the column.
ALTER TABLE desk.workflow_run
    ADD COLUMN IF NOT EXISTS run_source text NOT NULL DEFAULT 'fixture'
        CHECK (run_source IN ('fixture','market'));

CREATE OR REPLACE FUNCTION desk.workflow_run_source_frozen() RETURNS trigger
LANGUAGE plpgsql SET search_path = desk, pg_temp AS $$
BEGIN
    IF NEW.run_source IS DISTINCT FROM OLD.run_source THEN
        RAISE EXCEPTION 'workflow_run.run_source is set at run start and never changed'
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;

DROP TRIGGER IF EXISTS workflow_run_source_frozen ON desk.workflow_run;
CREATE TRIGGER workflow_run_source_frozen BEFORE UPDATE OF run_source ON desk.workflow_run
    FOR EACH ROW EXECUTE FUNCTION desk.workflow_run_source_frozen();
REVOKE ALL ON FUNCTION desk.workflow_run_source_frozen() FROM PUBLIC;
-- @migration 0015_market_runs.sql
-- 0015: Market runs (task BE-MARKET, Phase 3).
--
-- A Market run has no fixture: its prices, clock and evidence come from ingested venue data for
-- one real symbol on one connection, on the wall clock, over a full regular session.
--   * workflow_run.fixture is present exactly for fixture runs; market_symbol and
--     market_connection_id exactly for market runs.
--   * run_clock.bar: 0..23 for simulated (fixture) clocks, 0..389 for wall clocks (minutes since
--     the regular open, 09:30-16:00 ET).
--   * run_source = 'market' needs a wall clock (checked at commit, both tables), so a label alone
--     never makes a fixture-priced, simulated run a Market run.

ALTER TABLE desk.workflow_run ALTER COLUMN fixture DROP NOT NULL;
ALTER TABLE desk.workflow_run ADD COLUMN IF NOT EXISTS market_symbol text
    CHECK (market_symbol IS NULL OR market_symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$');
ALTER TABLE desk.workflow_run ADD COLUMN IF NOT EXISTS market_connection_id uuid;
ALTER TABLE desk.workflow_run DROP CONSTRAINT IF EXISTS workflow_run_source_inputs;
ALTER TABLE desk.workflow_run ADD CONSTRAINT workflow_run_source_inputs CHECK (
    (run_source = 'fixture' AND fixture IS NOT NULL
        AND market_symbol IS NULL AND market_connection_id IS NULL)
    OR (run_source = 'market' AND fixture IS NULL
        AND market_symbol IS NOT NULL AND market_connection_id IS NOT NULL)
);
ALTER TABLE desk.workflow_run DROP CONSTRAINT IF EXISTS workflow_run_market_connection_fk;
ALTER TABLE desk.workflow_run ADD CONSTRAINT workflow_run_market_connection_fk
    FOREIGN KEY (tenant_id, market_connection_id) REFERENCES desk.broker_connection;

ALTER TABLE desk.run_clock DROP CONSTRAINT IF EXISTS run_clock_bar_check;
ALTER TABLE desk.run_clock DROP CONSTRAINT IF EXISTS run_clock_bar_range;
ALTER TABLE desk.run_clock ADD CONSTRAINT run_clock_bar_range CHECK (
    bar >= 0 AND last_bar >= 0
    AND bar <= CASE WHEN clock_kind = 'wall' THEN 389 ELSE 23 END
    AND last_bar <= CASE WHEN clock_kind = 'wall' THEN 389 ELSE 23 END
);

-- run_source = 'market' needs a wall clock, checked at commit (the run row is inserted before
-- its clock).
CREATE OR REPLACE FUNCTION desk.market_run_needs_wall_clock() RETURNS trigger
LANGUAGE plpgsql SET search_path = desk, pg_temp AS $$
DECLARE r record;
BEGIN
    FOR r IN
        SELECT w.run_id, c.clock_kind
          FROM desk.workflow_run w
          LEFT JOIN desk.run_clock c ON c.tenant_id = w.tenant_id AND c.run_id = w.run_id
         WHERE w.tenant_id = NEW.tenant_id AND w.run_id = NEW.run_id
           AND w.run_source = 'market'
    LOOP
        IF r.clock_kind IS DISTINCT FROM 'wall' THEN
            RAISE EXCEPTION 'market run % needs a wall clock', r.run_id
                USING ERRCODE = 'check_violation';
        END IF;
    END LOOP;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION desk.market_run_needs_wall_clock() FROM PUBLIC;

DROP TRIGGER IF EXISTS workflow_run_market_wall_clock ON desk.workflow_run;
CREATE CONSTRAINT TRIGGER workflow_run_market_wall_clock
    AFTER INSERT OR UPDATE ON desk.workflow_run
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION desk.market_run_needs_wall_clock();
DROP TRIGGER IF EXISTS run_clock_market_wall_clock ON desk.run_clock;
CREATE CONSTRAINT TRIGGER run_clock_market_wall_clock
    AFTER INSERT OR UPDATE ON desk.run_clock
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION desk.market_run_needs_wall_clock();

-- Tape events of a Market run carry the minute of the regular session (0..389).
ALTER TABLE desk.trace_event DROP CONSTRAINT IF EXISTS trace_event_display_bar_check;
ALTER TABLE desk.trace_event DROP CONSTRAINT IF EXISTS trace_event_display_bar_range;
ALTER TABLE desk.trace_event ADD CONSTRAINT trace_event_display_bar_range
    CHECK (display_bar BETWEEN 0 AND 389);

-- Data step: workspace owners seeded before live access existed get the `live:unlock` scope
-- (new seeds get it from OWNER_SCOPES). Owners only; idempotent.
UPDATE desk.membership
   SET scopes = array_append(scopes, 'live:unlock')
 WHERE role = 'owner' AND NOT ('live:unlock' = ANY (scopes));
-- @migration 0016_venue_binding.sql
-- 0016: shared-venue binding and comparison (task FIX-EXEC2).
--
-- * Bindings count only connections that stand for a real broker account: never a draft whose
--   reference is still `pending:` (a live step 1 inserts one in any tenant) nor a seeded `local:`
--   placeholder, and only the connection the account is routed to (paper: no active simulator
--   connection; live: the one live access chose). Unique per broker account already holds:
--   UNIQUE (broker, environment, external_account_ref) on desk.broker_connection (0001).
--   Neither binding depends on the account being unlocked now: revoke, relock and expiry clear
--   the unlock, and exits must still be served.
-- * desk.venue_comparison: the account worker's comparison of a shared broker account (Alpaca
--   paper or live) with the books. Cash and positions are compared as changes from a baseline
--   reading, because the broker account's cash and holdings need not match the desk's opening
--   figures (paper cash is seeded; a live account may hold shares the desk never bought).

-- Cross-tenant by design (accepted): alpaca_paper_bindings() and alpaca_live_bindings() return
-- external_account_ref to desk_worker for every tenant. The worker must match the broker account
-- its keys reach (GET /v2/account id) to exactly one desk account, so it reads the bindings before
-- it knows the tenant; everything after the match runs tenant-scoped. The ref is a broker account
-- number, not a credential. Only desk_worker may execute these.

-- Paper: a seeded placeholder (`local:`) or a draft (`pending:`) is not a broker account, and the
-- connection must be the one the account's orders go to (the simulator connection wins the
-- routing, as in storage::connections::gateway_for_account).
CREATE OR REPLACE FUNCTION desk.alpaca_paper_bindings()
RETURNS TABLE (tenant_id uuid, account_id uuid, external_account_ref text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = desk, pg_temp AS $$
    SELECT c.tenant_id, c.account_id, c.external_account_ref FROM desk.broker_connection c
     WHERE c.broker = 'alpaca' AND c.environment = 'paper' AND c.support_status <> 'withdrawn'
       AND c.external_account_ref NOT LIKE 'pending:%'
       AND c.external_account_ref NOT LIKE 'local:%'
       AND NOT EXISTS (SELECT 1 FROM desk.broker_connection s
                        WHERE s.tenant_id = c.tenant_id AND s.account_id = c.account_id
                          AND s.environment = 'paper' AND s.broker = 'simulator'
                          AND s.support_status <> 'withdrawn')
$$;
REVOKE ALL ON FUNCTION desk.alpaca_paper_bindings() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION desk.alpaca_paper_bindings() TO desk_worker;

-- Paper Alpaca connections that do not name a broker account yet: whether the account routes to
-- them, and whether their setup draft is saved. Ids only.
CREATE OR REPLACE FUNCTION desk.alpaca_paper_placeholders()
RETURNS TABLE (tenant_id uuid, account_id uuid, connection_id uuid, routed boolean,
               configured boolean)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = desk, pg_temp AS $$
    SELECT c.tenant_id, c.account_id, c.connection_id,
           NOT EXISTS (SELECT 1 FROM desk.broker_connection s
                        WHERE s.tenant_id = c.tenant_id AND s.account_id = c.account_id
                          AND s.environment = 'paper' AND s.broker = 'simulator'
                          AND s.support_status <> 'withdrawn'),
           c.config ? 'draft'
      FROM desk.broker_connection c
     WHERE c.broker = 'alpaca' AND c.environment = 'paper' AND c.support_status <> 'withdrawn'
       AND (c.external_account_ref LIKE 'local:%' OR c.external_account_ref LIKE 'pending:%')
$$;
REVOKE ALL ON FUNCTION desk.alpaca_paper_placeholders() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION desk.alpaca_paper_placeholders() TO desk_worker;

-- The paper worker names the broker account its keys reach (`GET /v2/account` id) on the one
-- placeholder connection the account's orders are routed to. Nothing happens when a connection
-- already names that broker account, or when zero or several placeholders are routed (several:
-- tenants pointing at the same broker account stay ambiguous). Returns the account it named.
-- V-6 (FIX2-EXEC): only a placeholder whose setup draft is saved (the tenant configured Alpaca
-- paper) is ever named, and only while it is the single routed placeholder across tenants: a
-- tenant that never configured Alpaca paper never receives the operator's paper account and its
-- fills. The reference must look like a venue account id (letters, digits and dashes, at most 64
-- characters; Alpaca's is a UUID).
CREATE OR REPLACE FUNCTION desk.adopt_alpaca_paper_account(p_ref text)
RETURNS TABLE (tenant_id uuid, account_id uuid)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = desk, pg_temp AS $$
DECLARE
    v_tenant uuid;
    v_account uuid;
    v_connection uuid;
    v_count int;
BEGIN
    IF p_ref IS NULL OR p_ref !~ '^[A-Za-z0-9][A-Za-z0-9-]{0,63}$' THEN
        RETURN;
    END IF;
    IF EXISTS (SELECT 1 FROM desk.broker_connection x
                WHERE x.broker = 'alpaca' AND x.environment = 'paper'
                  AND x.external_account_ref = p_ref) THEN
        RETURN;
    END IF;
    SELECT count(*) INTO v_count FROM desk.alpaca_paper_placeholders() p WHERE p.routed;
    IF v_count <> 1 THEN
        RETURN;
    END IF;
    SELECT p.tenant_id, p.account_id, p.connection_id INTO v_tenant, v_account, v_connection
      FROM desk.alpaca_paper_placeholders() p WHERE p.routed AND p.configured;
    IF v_connection IS NULL THEN
        RETURN;
    END IF;
    UPDATE desk.broker_connection c SET external_account_ref = p_ref, updated_at = now()
     WHERE c.tenant_id = v_tenant AND c.connection_id = v_connection;
    RETURN QUERY SELECT v_tenant, v_account;
END $$;
REVOKE ALL ON FUNCTION desk.adopt_alpaca_paper_account(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION desk.adopt_alpaca_paper_account(text) TO desk_worker;

CREATE OR REPLACE FUNCTION desk.alpaca_live_bindings()
RETURNS TABLE (tenant_id uuid, account_id uuid, external_account_ref text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = desk, pg_temp AS $$
    SELECT c.tenant_id, c.account_id, c.external_account_ref FROM desk.broker_connection c
      JOIN desk.live_access l
        ON l.tenant_id = c.tenant_id AND l.account_id = c.account_id
       AND l.connection_id = c.connection_id
     WHERE c.broker = 'alpaca' AND c.environment = 'live' AND c.support_status <> 'withdrawn'
       AND c.external_account_ref NOT LIKE 'pending:%'
$$;
REVOKE ALL ON FUNCTION desk.alpaca_live_bindings() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION desk.alpaca_live_bindings() TO desk_worker;

CREATE TABLE IF NOT EXISTS desk.venue_comparison (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    -- The broker's cash and the ledger's cash read together; later changes must agree.
    broker_cash_baseline numeric(24,8) NOT NULL,
    ledger_cash_baseline numeric(24,8) NOT NULL,
    cash_baseline_at timestamptz NOT NULL,
    -- A baseline counts once a second reading agrees with it (a fill may land between the venue
    -- read and the books' sync of the first one).
    cash_baseline_confirmed boolean NOT NULL DEFAULT false,
    -- Per desk instrument: {"offset": venue qty - desk qty at first sight, "at": time,
    -- "confirmed": bool}.
    position_baseline jsonb NOT NULL DEFAULT '{}'::jsonb,
    -- The differences of the previous comparison: a break opens only when one is seen twice.
    pending jsonb NOT NULL DEFAULT '{}'::jsonb,
    compared_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, account_id),
    FOREIGN KEY (tenant_id, account_id, environment) REFERENCES desk.account
);
ALTER TABLE desk.venue_comparison ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.venue_comparison FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.venue_comparison;
CREATE POLICY tenant_scope ON desk.venue_comparison
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());
REVOKE ALL ON desk.venue_comparison FROM PUBLIC;
GRANT SELECT, INSERT, UPDATE ON desk.venue_comparison TO desk_worker;
-- @migration 0017_live_gate_hardening.sql
-- 0017: live gate hardening (fix round 1, task FIX-GATE). Only ever narrows what a role may do.
--
-- R4-7  The daily-loss guard is locked on in the live book (it enforces the live daily ceiling of
--       live-access step 3), like stale data, uncovered shares and authority expiry.
-- R4-10 account_guard.environment can no longer be rewritten (the live lock keys on it), and must
--       name the live book whenever the account id is a live account.
-- R4-10 A published, superseded or revoked model profile revision never goes back to draft (which
--       would make it deletable under 0011's draft_delete_only policy).
-- R1-8  desk_worker loses INSERT/UPDATE on desk.membership (scopes) and on desk.broker_connection
--       (it may touch config and updated_at only): routing, environment, venue account and
--       credentials of a connection are written by the API alone.
-- R1-8  A new alpaca_live entry intent needs an unlocked, unrevoked, unexpired live access and an
--       entry-enabled live account (database clock), whoever inserts it. Exit, protective and
--       flatten intents are never held back.

-- R4-7: switch the guard back on in any live row first, so the replacement CHECK validates.
UPDATE desk.account_guard SET daily_loss = true, updated_at = now()
 WHERE environment = 'live' AND NOT daily_loss;
ALTER TABLE desk.account_guard DROP CONSTRAINT IF EXISTS account_guard_live_locked;
ALTER TABLE desk.account_guard ADD CONSTRAINT account_guard_live_locked
    CHECK (environment = 'paper' OR (daily_loss AND stale_data AND uncovered AND authority_expiry))
    NOT VALID;
ALTER TABLE desk.account_guard VALIDATE CONSTRAINT account_guard_live_locked;

-- R4-10: desk_api updates the switches only, never the environment or the key.
REVOKE UPDATE ON desk.account_guard FROM desk_api;
GRANT UPDATE (daily_loss, stale_data, agent_timeout, uncovered, authority_expiry, updated_at,
              updated_by)
    ON desk.account_guard TO desk_api;

CREATE OR REPLACE FUNCTION desk.account_guard_environment() RETURNS trigger
LANGUAGE plpgsql SET search_path = desk, pg_temp AS $$
BEGIN
    IF TG_OP = 'UPDATE' AND NEW.environment IS DISTINCT FROM OLD.environment THEN
        RAISE EXCEPTION 'account_guard.environment is fixed'
            USING ERRCODE = 'check_violation';
    END IF;
    IF NEW.environment <> 'live' AND EXISTS (
        SELECT 1 FROM desk.account a
         WHERE a.tenant_id = NEW.tenant_id AND a.account_id = NEW.account_id
           AND a.environment = 'live') THEN
        RAISE EXCEPTION 'the guards of a live account are live guards'
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION desk.account_guard_environment() FROM PUBLIC;
DROP TRIGGER IF EXISTS account_guard_environment ON desk.account_guard;
CREATE TRIGGER account_guard_environment
    BEFORE INSERT OR UPDATE ON desk.account_guard
    FOR EACH ROW EXECUTE FUNCTION desk.account_guard_environment();

-- R4-10: no way back to draft.
CREATE OR REPLACE FUNCTION desk.model_profile_no_redraft() RETURNS trigger
LANGUAGE plpgsql SET search_path = desk, pg_temp AS $$
BEGIN
    IF OLD.status <> 'draft' AND NEW.status = 'draft' THEN
        RAISE EXCEPTION 'a % model profile revision never becomes a draft again', OLD.status
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION desk.model_profile_no_redraft() FROM PUBLIC;
DROP TRIGGER IF EXISTS model_profile_no_redraft ON desk.model_profile_version;
CREATE TRIGGER model_profile_no_redraft
    BEFORE UPDATE OF status ON desk.model_profile_version
    FOR EACH ROW EXECUTE FUNCTION desk.model_profile_no_redraft();

-- R1-8: narrower worker grants.
REVOKE INSERT, UPDATE ON desk.membership FROM desk_worker;
REVOKE INSERT, UPDATE ON desk.broker_connection FROM desk_worker;
GRANT UPDATE (config, updated_at) ON desk.broker_connection TO desk_worker;

-- R1-8: a live entry intent only while live access is unlocked. Runs as the caller, so row-level
-- security scopes the lookup to its tenant (desk_api and desk_worker read live_access).
CREATE OR REPLACE FUNCTION desk.live_entry_intent_guard() RETURNS trigger
LANGUAGE plpgsql SET search_path = desk, pg_temp AS $$
BEGIN
    IF NEW.gateway = 'alpaca_live' AND NEW.kind = 'entry'
       AND (TG_OP = 'INSERT' OR OLD.gateway IS DISTINCT FROM NEW.gateway
            OR OLD.kind IS DISTINCT FROM NEW.kind) THEN
        IF NOT EXISTS (
            SELECT 1 FROM desk.live_access l
              JOIN desk.account a
                ON a.tenant_id = l.tenant_id AND a.account_id = l.account_id
               AND a.environment = 'live'
             WHERE l.tenant_id = NEW.tenant_id AND l.account_id = NEW.account_id
               AND l.unlocked_at IS NOT NULL AND l.revoked_at IS NULL
               AND l.authority_expires_at > now() AND a.entry_enabled
        ) THEN
            RAISE EXCEPTION 'a live entry intent requires an unlocked live access'
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION desk.live_entry_intent_guard() FROM PUBLIC;
DROP TRIGGER IF EXISTS order_intent_live_entry_guard ON desk.order_intent;
CREATE TRIGGER order_intent_live_entry_guard
    BEFORE INSERT OR UPDATE OF gateway, kind ON desk.order_intent
    FOR EACH ROW EXECUTE FUNCTION desk.live_entry_intent_guard();
-- @migration 0018_strategy_approval.sql
-- 0018: human approval of a strategy version for live entries (fix round 1, task FIX-APPROVE).
--
-- R3-6 refuses a live entry unless its strategy version is approved and reviewed. Strategy
-- versions are global reference data loaded from manifests, read-only to the app roles, so a
-- person records the approval here instead: an append-only, tenant-scoped event log. A live entry
-- is allowed when the manifest itself is approved and reviewed, or when this tenant's latest event
-- for the version is 'approve' and its recorded digest equals the version's current
-- content_digest (a changed manifest voids the approval). Approval alone never unlocks live and
-- never sends an order: every other live condition still applies.
--
-- Only desk_api inserts (a signed-in person through /v1, never the service token); desk_worker
-- reads; desk_research has nothing. Nobody updates or deletes.

CREATE TABLE IF NOT EXISTS desk.strategy_approval (
    tenant_id uuid NOT NULL REFERENCES desk.tenant,
    seq bigint GENERATED ALWAYS AS IDENTITY,
    approval_id uuid NOT NULL DEFAULT gen_random_uuid(),
    strategy_version_id text NOT NULL REFERENCES desk.strategy_version,
    manifest_digest text NOT NULL CHECK (manifest_digest LIKE 'sha256:%'),
    action text NOT NULL CHECK (action IN ('approve', 'withdraw')),
    actor_user_id uuid NOT NULL,
    note text CHECK (note IS NULL OR length(note) <= 500),
    occurred_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, seq),
    UNIQUE (approval_id),
    FOREIGN KEY (tenant_id, actor_user_id) REFERENCES desk.app_user (tenant_id, user_id)
);

CREATE INDEX IF NOT EXISTS strategy_approval_latest
    ON desk.strategy_approval (tenant_id, strategy_version_id, seq DESC);

ALTER TABLE desk.strategy_approval ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.strategy_approval FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.strategy_approval;
CREATE POLICY tenant_scope ON desk.strategy_approval
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.strategy_approval FROM PUBLIC;
REVOKE ALL ON desk.strategy_approval FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.strategy_approval TO desk_api;
GRANT SELECT ON desk.strategy_approval TO desk_worker;
-- @migration 0019_market_quote_executable.sql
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
-- @migration 0020_intent_kind_side.sql
-- 0020: an order intent's kind and side agree (task FIX2-EXEC, V-4).
--
-- The desk is long only: an entry buys, and a protective stop, an exit or a flatten sells. The
-- worker reads what a command does to risk from kind and side together, and the live entry guard
-- (0017) keys on kind = 'entry'; a sell entry or a non-entry buy would be read differently by the
-- two. Added NOT VALID then validated, so the existing rows are checked without a long lock.
ALTER TABLE desk.order_intent DROP CONSTRAINT IF EXISTS order_intent_kind_side;
ALTER TABLE desk.order_intent ADD CONSTRAINT order_intent_kind_side
    CHECK ((kind = 'entry') = (side = 'buy')) NOT VALID;
ALTER TABLE desk.order_intent VALIDATE CONSTRAINT order_intent_kind_side;
-- @migration 0021_alpaca_paper_taken.sql
-- 0021: one install's Alpaca paper account serves one desk account (fix round 2, task FIX2-GATE,
-- finding V-11).
--
-- The paper account worker holds one set of Alpaca paper keys, so it reaches exactly one broker
-- account, and it serves the one desk account bound to it (0016: alpaca_paper_bindings,
-- adopt_alpaca_paper_account). A second desk account routed to Alpaca paper (another tenant, or
-- another account of the same tenant) would never be served: its orders stay unsent and nothing
-- says why. activateConnection asks this function first and refuses the switch with a clear 409.
--
-- desk_api cannot see other tenants' connections (RLS), so this SECURITY DEFINER function answers
-- with a boolean only: never a tenant, an account or an external_account_ref. "Routed to Alpaca
-- paper" is read from table columns exactly as 0016 reads it (an Alpaca paper connection not
-- withdrawn, and no active simulator connection on its account: the simulator wins the routing),
-- bound or still a placeholder: two routed placeholders leave the adoption ambiguous and both
-- unserved. A connection that already carries the real paper account's reference (bound) counts
-- too, even while its account routes back to the simulator (review F, round 3): binding a second
-- account would leave one of them unserved. Without a tenant in the session (desk.current_tenant() NULL) every routed account
-- counts, so the answer is "taken" (fails closed).
CREATE OR REPLACE FUNCTION desk.alpaca_paper_taken(p_connection uuid)
RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = desk, pg_temp AS $$
    SELECT EXISTS (
        SELECT 1 FROM desk.broker_connection c
         WHERE c.broker = 'alpaca' AND c.environment = 'paper' AND c.support_status <> 'withdrawn'
           AND (NOT EXISTS (SELECT 1 FROM desk.broker_connection s
                             WHERE s.tenant_id = c.tenant_id AND s.account_id = c.account_id
                               AND s.environment = 'paper' AND s.broker = 'simulator'
                               AND s.support_status <> 'withdrawn')
                -- Review F: a connection that already names the real paper account (bound,
                -- even while its account routes back to the simulator) keeps it taken.
                OR (c.external_account_ref NOT LIKE 'pending:%'
                    AND c.external_account_ref NOT LIKE 'local:%'))
           AND NOT EXISTS (SELECT 1 FROM desk.broker_connection t
                            WHERE t.tenant_id = desk.current_tenant()
                              AND t.connection_id = p_connection
                              AND t.tenant_id = c.tenant_id AND t.account_id = c.account_id))
$$;
REVOKE ALL ON FUNCTION desk.alpaca_paper_taken(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION desk.alpaca_paper_taken(uuid) TO desk_api;
-- @migration 0022_live_connection_exposure_guard.sql
-- 0022: a live account's venue connection cannot be withdrawn or rebound while the account holds
-- exposure there (fix round 3, task FIX3-EXEC, V-1 leftover).
--
-- No application path withdraws or rebinds a live Alpaca connection while the live account holds
-- exposure (live_access refuses a rebind with exposure; the routing switch refuses live
-- accounts), but nothing in the database stopped it. Withdrawing the connection drops the
-- worker's venue binding, and rebinding it points the books at another broker account: either
-- way the open position's stops, exits, cancels and fills would stop being served.
--
-- This trigger refuses, on a connection that is a live account's live_access connection, while
-- that account has open exposure:
--   * setting support_status to 'withdrawn';
--   * changing external_account_ref, broker, environment or account_id.
-- Other columns (alias, credential_ref, endpoint, config, other status values) are untouched.
--
-- Exposure is exactly storage::connections::open_exposure (venue_counts[..3]): an open position
-- episode (state <> 'closed' or held_qty > 0) or an open lot; an order intent in a live state or
-- with an unpublished outbox command; a held risk reservation. Breaks are not exposure.
-- The list of live states is storage::positions::LIVE_STATES, copied literally: keep the two in
-- step.
--
-- Matched on live_access.connection_id only, never on the unlock: exposure left after a revoke or
-- an expiry is exactly the case that matters. SECURITY DEFINER with an explicit OLD.tenant_id
-- filter, so the lookup never depends on the caller's session tenant or grants (an unset tenant
-- would otherwise read as "no exposure" and fail open). Raises check_violation, like
-- live_entry_guard (0009), so storage maps it to a conflict.
CREATE OR REPLACE FUNCTION desk.live_connection_exposure_guard() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = desk, pg_temp AS $$
DECLARE
    v_account uuid;
BEGIN
    IF NOT ((NEW.support_status = 'withdrawn' AND OLD.support_status <> 'withdrawn')
            OR NEW.external_account_ref IS DISTINCT FROM OLD.external_account_ref
            OR NEW.broker IS DISTINCT FROM OLD.broker
            OR NEW.environment IS DISTINCT FROM OLD.environment
            OR NEW.account_id IS DISTINCT FROM OLD.account_id) THEN
        RETURN NEW;
    END IF;
    SELECT l.account_id INTO v_account FROM desk.live_access l
     WHERE l.tenant_id = OLD.tenant_id AND l.connection_id = OLD.connection_id
     LIMIT 1;
    IF v_account IS NULL THEN
        RETURN NEW;
    END IF;
    IF EXISTS (SELECT 1 FROM desk.position_episode e
                WHERE e.tenant_id = OLD.tenant_id AND e.account_id = v_account
                  AND (e.state <> 'closed' OR e.held_qty > 0))
       OR EXISTS (SELECT 1 FROM desk.lot t
                   WHERE t.tenant_id = OLD.tenant_id AND t.account_id = v_account
                     AND t.quantity_open > 0)
       OR EXISTS (SELECT 1 FROM desk.order_intent i
                   WHERE i.tenant_id = OLD.tenant_id AND i.account_id = v_account
                     AND (i.state IN ('risk_accepted','ready','submitting','acknowledged',
                                      'partially_filled','cancel_pending','replace_pending',
                                      'submission_unknown')
                          OR EXISTS (SELECT 1 FROM desk.outbox o
                                      WHERE o.tenant_id = i.tenant_id
                                        AND o.intent_id = i.intent_id
                                        AND o.published_at IS NULL)))
       OR EXISTS (SELECT 1 FROM desk.risk_reservation r
                   WHERE r.tenant_id = OLD.tenant_id AND r.account_id = v_account
                     AND r.state = 'held') THEN
        RAISE EXCEPTION 'live connection holds exposure: it cannot be withdrawn or rebound while the live account has open positions, orders or reservations'
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION desk.live_connection_exposure_guard() FROM PUBLIC;
DROP TRIGGER IF EXISTS live_connection_exposure_guard ON desk.broker_connection;
CREATE TRIGGER live_connection_exposure_guard
    BEFORE UPDATE ON desk.broker_connection
    FOR EACH ROW EXECUTE FUNCTION desk.live_connection_exposure_guard();
-- @migration 0023_decision_amendment.sql
-- 0023: the user's plan change on approval (Ennead_8 plan negotiation, A-data-contracts §5.7).
--
-- The proposal is digest-bound, so a moved stop or Target 2 is stored beside it, never inside it.
-- T1 (admission::accept_in_tx) computes the effective terms in memory and inserts this row only on
-- the accept path, immediately before reserve_entry, in the same transaction: a refused approval
-- (LIVE_DISABLED, POLICY_REJECTED, EXPIRED, QUOTE_STALE, ...) leaves no row. reserve_entry still
-- binds the original proposal digest, and the decision expiry is unchanged. One row per decision.
--
-- Only desk_api inserts (a signed-in person through /v1, never the service token); desk_worker
-- reads; desk_research has nothing. Append-only: nobody updates or deletes. Target 2 itself needs
-- no migration (it lives in the digest-bound exit_policy JSON).

CREATE TABLE IF NOT EXISTS desk.decision_amendment (
    tenant_id uuid NOT NULL,
    decision_id uuid NOT NULL,
    crew_stop numeric(18,2) NOT NULL,
    stop_trigger numeric(18,2) NOT NULL,
    crew_target2 numeric(18,2),
    target2 numeric(18,2),
    stress_exit_price numeric(18,2) NOT NULL,
    planned_loss numeric(18,2) NOT NULL CHECK (planned_loss > 0),
    stress_loss numeric(18,2) NOT NULL CHECK (stress_loss > 0),
    terms_digest text NOT NULL CHECK (terms_digest LIKE 'sha256:%'),
    actor_user_id uuid NOT NULL,
    created_at timestamptz NOT NULL,
    CHECK ((crew_target2 IS NULL) = (target2 IS NULL)),
    PRIMARY KEY (tenant_id, decision_id),
    FOREIGN KEY (tenant_id, decision_id) REFERENCES desk.decision (tenant_id, decision_id),
    FOREIGN KEY (tenant_id, actor_user_id) REFERENCES desk.app_user (tenant_id, user_id)
);

ALTER TABLE desk.decision_amendment ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.decision_amendment FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.decision_amendment;
CREATE POLICY tenant_scope ON desk.decision_amendment
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.decision_amendment FROM PUBLIC;
REVOKE ALL ON desk.decision_amendment FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.decision_amendment TO desk_api;
GRANT SELECT ON desk.decision_amendment TO desk_worker;
-- @migration 0024_workflow_run_fixture_t2.sql
-- 0024: the Ennead_8 Target 2 fixture session can be run (A-data-contracts §5.4.1, rulings §21).
--
-- 0003 limits workflow_run.fixture to the two original sessions; earnings-session-t2 (strategy
-- event-continuation@5, Target 2 51.10) is a third fixture session. Additive: every existing row
-- still satisfies the widened CHECK. No RLS or grant change (the table keeps its policies).

ALTER TABLE desk.workflow_run DROP CONSTRAINT IF EXISTS workflow_run_fixture_check;
ALTER TABLE desk.workflow_run ADD CONSTRAINT workflow_run_fixture_check
    CHECK (fixture IN ('earnings-session','wide-spread-session','earnings-session-t2'));
-- @migration 0025_team_question.sql
-- 0025: team questions (docs/superpowers/specs/2026-12-01-team-questions.md).
--
-- The autonomous team pauses when code decides a person must answer. The worker stores the
-- question here through /internal/v1 (desk_api writes it for the service), a person answers
-- through /v1, and the answer resumes the paused research thread via a run.answer job. No answer
-- by the deadline applies the question's default (reported lazily; the worker resumes the team
-- from the timeout job). A question only resumes the thread with one of its listed options: it
-- never unlocks live, changes limits or widens authority. Paper runs only (checked in the API).
--
-- Rows are answered exactly once (UPDATE ... WHERE answer IS NULL). desk_api reads, inserts and
-- updates; desk_worker and desk_research have nothing.

CREATE TABLE IF NOT EXISTS desk.team_question (
    tenant_id uuid NOT NULL,
    run_id uuid NOT NULL,
    question_id text NOT NULL,          -- "q-" + 16 hex, made by the worker
    kind text NOT NULL CHECK (kind IN ('question','budget','off_top_strategy','override_objection','lesson')),
    question text NOT NULL,
    options jsonb NOT NULL CHECK (jsonb_typeof(options) = 'array'
                                  AND jsonb_array_length(options) BETWEEN 2 AND 6),
    default_answer text NOT NULL,       -- one of options
    plan_digest text,
    asked_at timestamptz NOT NULL DEFAULT now(),
    deadline_at timestamptz NOT NULL,
    answer text,                        -- one of options once answered
    answered_by text CHECK (answered_by IN ('user','timeout')),
    answered_at timestamptz,
    CHECK ((answer IS NULL) = (answered_by IS NULL) AND (answer IS NULL) = (answered_at IS NULL)),
    PRIMARY KEY (tenant_id, run_id, question_id),
    FOREIGN KEY (tenant_id, run_id) REFERENCES desk.workflow_run (tenant_id, run_id)
);

ALTER TABLE desk.team_question ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.team_question FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.team_question;
CREATE POLICY tenant_scope ON desk.team_question
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.team_question FROM PUBLIC;
REVOKE ALL ON desk.team_question FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT, UPDATE ON desk.team_question TO desk_api;

-- The answer / timeout job kind. desk_api already holds INSERT on desk.research_job (0008).
ALTER TABLE desk.research_job DROP CONSTRAINT IF EXISTS research_job_kind_check;
ALTER TABLE desk.research_job ADD CONSTRAINT research_job_kind_check
    CHECK (kind IN ('run.start','run.resume','run.watch','run.review','model.check','run.answer'));
-- @migration 0026_agent_exit.sql
-- The team in the trade (docs/superpowers/specs/2026-12-01-team-in-trade.md): `requestRunExit`
-- runs in desk-api and queues the supervisor's own exit order. The protection sizing it shares
-- with the supervisor reads the account worker's venue comparison, so desk_api may read it.
-- Read only; the table stays RLS-scoped and written by desk_worker alone.
GRANT SELECT ON desk.venue_comparison TO desk_api;
-- @migration 0028_append_only_books.sql
-- Round 3, R-C 6: the books that must be append-only are, in the database and not only in the code.
-- 0006 granted INSERT, UPDATE on every table to desk_api and desk_worker and revoked UPDATE only on
-- some. No code path updates a receipt revision, an execution, an approval or an inbox row (checked
-- over every UPDATE statement of crates/, services/ and db/; the only UPDATEs of these tables are in
-- tests, which run as the table owner). A correction is a new row.
--
-- desk.dispatch_attempt is written in two steps by the worker (`dispatch::finish_attempt` and the
-- in-flight recovery): it is inserted `in_flight`, then its outcome is recorded. That is all that
-- may change, so UPDATE stays only on those columns; its identity (account, intent, command,
-- attempt, writer epoch, client order id, start time) is immutable.
REVOKE UPDATE ON desk.receipt_revision, desk.execution, desk.approval, desk.inbox
    FROM desk_api, desk_worker;

REVOKE UPDATE ON desk.dispatch_attempt FROM desk_api, desk_worker;
GRANT UPDATE (outcome, native_order_id, native_status, response_digest, completed_at)
    ON desk.dispatch_attempt TO desk_worker;
-- @migration 0029_market_quote_confirmation.sql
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
-- @migration 0030_usage_attempt_basis_latency.sql
-- 0030: bounded life of a pending usage attempt, and the observed latency (R-F F10, F13; round 3).
--
-- cost_basis: NULL for an attempt priced from the provider's report or the price table.
--   'upper_bound'            the billing stayed unknown (a timeout, or a route with no price, on a
--                            provider with no cost lookup), so the reconciler settled the attempt
--                            as final at its reserved max_cost. Unknown billing is never zero.
--   'upper_bound_corrected'  a later real figure replaced that upper bound (once).
-- observed_latency_ms: the wall time of the provider call as the worker measured it. It was
--   accepted by settleUsageAttempt and dropped.
ALTER TABLE desk.usage_attempt
    ADD COLUMN IF NOT EXISTS cost_basis text
        CHECK (cost_basis IS NULL OR cost_basis IN ('upper_bound','upper_bound_corrected')),
    ADD COLUMN IF NOT EXISTS observed_latency_ms bigint
        CHECK (observed_latency_ms IS NULL OR observed_latency_ms >= 0);
-- @migration 0031_venue_health.sql
-- 0031: live readiness W0 (docs/superpowers/plans/2026-12-01-live-readiness-plan.md, design
-- docs/superpowers/specs/live/00-live-design.md M2).
--
-- desk.venue_health keeps a running count of failed reads of an account's venue, so an outage is
-- seen between reconcile passes and not only at lease time. One row per account. The account
-- worker writes it (storage::venue_health::{record_ok, record_failure}); desk-api reads it for the
-- health live block and the Go live broker step. last_error is a short reason only: never a key,
-- a header or a response body that could echo one.
--
-- The reconciliation_break kind CHECK (inline in frozen 0005, named reconciliation_break_kind_check)
-- gains the five live-readiness kinds: venue_unreadable (critical), unprotected_position
-- (critical, two-readings grace), live_baseline_drift (critical), foreign_holding (warning),
-- live_exposure_flag_off (warning). Severities are set by the writer, not by this CHECK. Every
-- existing kind stays. A break never unlocks live or widens a gate: each blocks entries only.

CREATE TABLE IF NOT EXISTS desk.venue_health (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    consecutive_failures integer NOT NULL DEFAULT 0 CHECK (consecutive_failures >= 0),
    last_ok_at timestamptz,
    last_error_at timestamptz,
    last_error text CHECK (last_error IS NULL OR length(last_error) <= 500),
    CHECK ((last_error IS NULL) = (last_error_at IS NULL)),
    PRIMARY KEY (tenant_id, account_id)
);

ALTER TABLE desk.venue_health ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.venue_health FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.venue_health;
CREATE POLICY tenant_scope ON desk.venue_health
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.venue_health FROM PUBLIC;
REVOKE ALL ON desk.venue_health FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT, UPDATE ON desk.venue_health TO desk_worker;
GRANT SELECT ON desk.venue_health TO desk_api;

ALTER TABLE desk.reconciliation_break DROP CONSTRAINT IF EXISTS reconciliation_break_kind_check;
ALTER TABLE desk.reconciliation_break ADD CONSTRAINT reconciliation_break_kind_check
    CHECK (kind IN ('conflicting_execution','unknown_submission','cash_mismatch','position_mismatch',
                    'external_activity','uncovered_quantity','writer_conflict','schema_drift',
                    'venue_unreadable','unprotected_position','live_baseline_drift','foreign_holding',
                    'live_exposure_flag_off'));
-- @migration 0032_alert_outbox.sql
-- 0032: live readiness W0 (docs/superpowers/plans/2026-12-01-live-readiness-plan.md, design
-- docs/superpowers/specs/live/00-live-design.md M6).
--
-- desk.alert_outbox records what an operator must know now: unprotected live shares, an unknown
-- submission, an unreadable venue, an entry cancelled by the 30 s rule, a worker stopping with
-- live exposure. Rows only: the webhook or pager sender is deferred by design (no new egress
-- path); the doctor and the UI read them. An alert never changes a gate.
--
-- Append-only the way 0028 makes books append-only: the app roles hold INSERT and SELECT and never
-- UPDATE or DELETE. A correction or an acknowledgement is a new row. kind is a snake_case name set
-- by the writer (storage::alerts::kind); payload is a JSON object and never carries key material.

CREATE TABLE IF NOT EXISTS desk.alert_outbox (
    tenant_id uuid NOT NULL,
    alert_id uuid NOT NULL,
    account_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind ~ '^[a-z][a-z0-9_]{0,63}$'),
    severity text NOT NULL CHECK (severity IN ('info','warning','critical')),
    payload jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(payload) = 'object'),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, alert_id)
);
CREATE INDEX IF NOT EXISTS alert_outbox_recent ON desk.alert_outbox (tenant_id, account_id, created_at DESC);

ALTER TABLE desk.alert_outbox ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.alert_outbox FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.alert_outbox;
CREATE POLICY tenant_scope ON desk.alert_outbox
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.alert_outbox FROM PUBLIC;
REVOKE ALL ON desk.alert_outbox FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.alert_outbox TO desk_worker, desk_api;
-- @migration 0033_live_baseline.sql
-- 0033: live readiness W0 (docs/superpowers/plans/2026-12-01-live-readiness-plan.md, design
-- docs/superpowers/specs/live/00-live-design.md M3).
--
-- desk.live_baseline is what the live venue account held at GO LIVE: its cash and every position,
-- including holdings outside the desk's instruments. desk-api writes one row inside the unlock
-- transaction, from the broker reading taken just before (a replay of the same unlock writes
-- none); reconcile compares against the newest row (breaks live_baseline_drift, foreign_holding).
-- Append-only: INSERT and SELECT only, never UPDATE or DELETE; a new GO LIVE is a new row.
--
-- cash is numeric (the scale of desk.account cash), never float. positions is a JSON array of
-- objects {"symbol": venue symbol, "qty": decimal string}; quantities are strings, never numbers.

CREATE TABLE IF NOT EXISTS desk.live_baseline (
    tenant_id uuid NOT NULL,
    account_id uuid NOT NULL,
    captured_at timestamptz NOT NULL,
    cash numeric(24,8) NOT NULL CHECK (cash >= 0 AND cash < 'Infinity'::numeric),
    positions jsonb NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(positions) = 'array'),
    PRIMARY KEY (tenant_id, account_id, captured_at)
);

ALTER TABLE desk.live_baseline ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.live_baseline FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.live_baseline;
CREATE POLICY tenant_scope ON desk.live_baseline
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.live_baseline FROM PUBLIC;
REVOKE ALL ON desk.live_baseline FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.live_baseline TO desk_api;
GRANT SELECT ON desk.live_baseline TO desk_worker;
-- @migration 0034_calibration.sql
-- 0034: market calibration (docs/superpowers/specs/2026-12-01-market-calibration-design.md, 6.1).
--
-- desk.calibration_bar: stored historical minute bars the calibration job replays (written by the
-- worker only). desk.calibration: one immutable, digested result per (symbol, strategy version,
-- data window); its status is derived from calibration_event and the clock, never stored.
-- desk.calibration_event: approve_live and revoke are written by a person (desk_api), suspend by the
-- worker's monitor (desk_worker); the policies below make the database enforce that split.
-- desk.calibration_use: one row per Market run that selected a pair scored from a stored calibration.
-- All four are append-only: nobody holds UPDATE or DELETE (0028 defines no reusable guard trigger,
-- so the missing grants are the guard).

CREATE TABLE IF NOT EXISTS desk.calibration_bar (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    feed text NOT NULL CHECK (feed IN ('iex','sip')),
    venue_ts timestamptz NOT NULL,
    open numeric(24,8) NOT NULL CHECK (open > 0),
    high numeric(24,8) NOT NULL CHECK (high > 0),
    low numeric(24,8) NOT NULL CHECK (low > 0),
    close numeric(24,8) NOT NULL CHECK (close > 0),
    volume numeric(24,8) NOT NULL CHECK (volume >= 0),
    trade_count bigint CHECK (trade_count >= 0),
    vwap numeric(24,8) CHECK (vwap > 0),
    received_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, connection_id, symbol, feed, venue_ts),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection,
    CHECK (low <= high)
);

CREATE TABLE IF NOT EXISTS desk.calibration (
    tenant_id uuid NOT NULL REFERENCES desk.tenant,
    calibration_id uuid NOT NULL DEFAULT gen_random_uuid(),
    digest text NOT NULL CHECK (digest LIKE 'sha256:%'),
    label text NOT NULL,                       -- 'cal-' || first 8 hex of the digest
    connection_id uuid NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    strategy_version_id text NOT NULL REFERENCES desk.strategy_version,
    manifest_digest text NOT NULL CHECK (manifest_digest LIKE 'sha256:%'),
    method_version text NOT NULL,              -- 'calib@1'
    params jsonb NOT NULL,                     -- MethodParams
    cost_model jsonb NOT NULL,                 -- CostModel
    seed bigint NOT NULL CHECK (seed >= 0),
    feed text NOT NULL CHECK (feed IN ('iex','sip')),
    universe_size integer NOT NULL CHECK (universe_size > 0),
    data_from date NOT NULL,
    data_to date NOT NULL,
    selection_from date NOT NULL,
    selection_to date NOT NULL,
    evaluation_from date NOT NULL,
    evaluation_to date NOT NULL,
    data_digest text NOT NULL CHECK (data_digest LIKE 'sha256:%'),
    family_size integer NOT NULL CHECK (family_size >= 1),
    signals integer NOT NULL CHECK (signals >= 0),
    unfilled integer NOT NULL CHECK (unfilled >= 0),
    selection_trades integer NOT NULL CHECK (selection_trades >= 0),
    sample_size integer NOT NULL CHECK (sample_size >= 0),      -- B trades
    trade_sessions integer NOT NULL CHECK (trade_sessions >= 0),
    ev_net numeric(24,8),
    lower_bound numeric(24,8),
    es95 numeric(24,8) CHECK (es95 IS NULL OR es95 >= 0),
    stdev numeric(24,8) CHECK (stdev IS NULL OR stdev >= 0),
    stress_ratio numeric(24,8) CHECK (stress_ratio IS NULL OR stress_ratio >= 2),
    model_support boolean NOT NULL,
    support_reasons text[] NOT NULL DEFAULT '{}',
    capacity_ok boolean NOT NULL,
    lambda numeric(24,8) NOT NULL CHECK (lambda >= 0),
    reserved_capital numeric(24,8) NOT NULL CHECK (reserved_capital > 0),
    valid_until timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, calibration_id),
    UNIQUE (tenant_id, digest),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection,
    CHECK (data_from <= selection_from AND selection_to < evaluation_from AND evaluation_to <= data_to),
    CHECK (NOT model_support OR (ev_net IS NOT NULL AND lower_bound IS NOT NULL
                                 AND es95 IS NOT NULL AND stdev IS NOT NULL AND stress_ratio IS NOT NULL))
);
CREATE INDEX IF NOT EXISTS calibration_latest
    ON desk.calibration (tenant_id, symbol, strategy_version_id, data_to DESC, created_at DESC);

CREATE TABLE IF NOT EXISTS desk.calibration_event (
    tenant_id uuid NOT NULL,
    seq bigint GENERATED ALWAYS AS IDENTITY,
    event_id uuid NOT NULL DEFAULT gen_random_uuid(),
    calibration_id uuid NOT NULL,
    action text NOT NULL CHECK (action IN ('approve_live','revoke','suspend')),
    actor_user_id uuid,
    reason_code text,
    detail jsonb NOT NULL DEFAULT '{}'::jsonb,
    note text CHECK (note IS NULL OR length(note) <= 500),
    occurred_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, seq),
    UNIQUE (event_id),
    FOREIGN KEY (tenant_id, calibration_id) REFERENCES desk.calibration,
    FOREIGN KEY (tenant_id, actor_user_id) REFERENCES desk.app_user (tenant_id, user_id),
    CHECK ((action = 'suspend') = (actor_user_id IS NULL)),
    CHECK (action <> 'suspend' OR reason_code IS NOT NULL)
);
CREATE INDEX IF NOT EXISTS calibration_event_latest
    ON desk.calibration_event (tenant_id, calibration_id, seq DESC);

-- One row per Market run that selected a pair scored from a stored calibration.
CREATE TABLE IF NOT EXISTS desk.calibration_use (
    tenant_id uuid NOT NULL,
    run_id uuid NOT NULL,
    calibration_id uuid NOT NULL,
    calibration_digest text NOT NULL,
    symbol text NOT NULL,
    strategy_version_id text NOT NULL,
    environment desk.environment NOT NULL,
    used_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, run_id),
    FOREIGN KEY (tenant_id, calibration_id) REFERENCES desk.calibration
);
CREATE INDEX IF NOT EXISTS calibration_use_by_calibration
    ON desk.calibration_use (tenant_id, calibration_id, used_at);

-- RLS and grants.
ALTER TABLE desk.calibration_bar ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.calibration_bar FORCE ROW LEVEL SECURITY;
ALTER TABLE desk.calibration ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.calibration FORCE ROW LEVEL SECURITY;
ALTER TABLE desk.calibration_event ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.calibration_event FORCE ROW LEVEL SECURITY;
ALTER TABLE desk.calibration_use ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.calibration_use FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS tenant_scope ON desk.calibration_bar;
CREATE POLICY tenant_scope ON desk.calibration_bar
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());
DROP POLICY IF EXISTS tenant_scope ON desk.calibration;
CREATE POLICY tenant_scope ON desk.calibration
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());
DROP POLICY IF EXISTS tenant_scope ON desk.calibration_use;
CREATE POLICY tenant_scope ON desk.calibration_use
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

DROP POLICY IF EXISTS tenant_read ON desk.calibration_event;
CREATE POLICY tenant_read ON desk.calibration_event FOR SELECT
    USING (tenant_id = desk.current_tenant());
DROP POLICY IF EXISTS person_writes ON desk.calibration_event;
CREATE POLICY person_writes ON desk.calibration_event FOR INSERT TO desk_api
    WITH CHECK (tenant_id = desk.current_tenant()
                AND action IN ('approve_live','revoke')
                AND actor_user_id IS NOT NULL);
DROP POLICY IF EXISTS worker_suspends ON desk.calibration_event;
CREATE POLICY worker_suspends ON desk.calibration_event FOR INSERT TO desk_worker
    WITH CHECK (tenant_id = desk.current_tenant()
                AND action = 'suspend'
                AND actor_user_id IS NULL);

REVOKE ALL ON desk.calibration_bar, desk.calibration, desk.calibration_event, desk.calibration_use
    FROM PUBLIC;
REVOKE ALL ON desk.calibration_bar, desk.calibration, desk.calibration_event, desk.calibration_use
    FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.calibration_bar TO desk_worker;
GRANT SELECT ON desk.calibration_bar TO desk_api;
GRANT SELECT, INSERT ON desk.calibration TO desk_worker;
GRANT SELECT ON desk.calibration TO desk_api;
GRANT SELECT, INSERT ON desk.calibration_event TO desk_api, desk_worker;
GRANT SELECT, INSERT ON desk.calibration_use TO desk_api, desk_worker;
-- @migration 0035_real_desk.sql
-- 0035: real desk (docs/superpowers/specs/2026-12-02-real-desk-design.md, 3.2 and 5.5).
--
-- desk.tenant.workspace_kind: 'demo' (default: every existing database, test and mock) or 'real'.
-- desk.market_universe.origin: 'owner' rows are today's rows; 'discovery' rows are written by the
-- worker for the daily shortlist (storage::discovery::sync_discovery_universe decides which; the
-- worker may insert and delete only those rows).
-- desk.discovery_policy: one mutable row per connection, changed by a person through the API.
-- desk.discovery_state: progress of the running scan and the worker's own modes; diagnostics only.
-- desk.discovery_scan, desk.discovery_candidate, desk.discovery_proposal: append-only; nobody holds
-- UPDATE or DELETE (as 0028 and 0034: the missing grants are the guard).
-- desk.mandate_discovery: whether a mandate trades the shortlist, kept outside the digested policy.

ALTER TABLE desk.tenant ADD COLUMN IF NOT EXISTS workspace_kind text NOT NULL DEFAULT 'demo'
    CHECK (workspace_kind IN ('demo','real'));

ALTER TABLE desk.market_universe ADD COLUMN IF NOT EXISTS origin text NOT NULL DEFAULT 'owner'
    CHECK (origin IN ('owner','discovery'));

CREATE TABLE IF NOT EXISTS desk.discovery_policy (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    policy jsonb NOT NULL,
    revision integer NOT NULL DEFAULT 1 CHECK (revision >= 1),
    updated_by uuid,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, connection_id),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection
);

CREATE TABLE IF NOT EXISTS desk.discovery_state (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    session_date date,
    phase text NOT NULL
        CHECK (phase IN ('idle','sources','filter','backfill','calibrate','rank','done','failed')),
    total integer NOT NULL DEFAULT 0 CHECK (total >= 0),
    done integer NOT NULL DEFAULT 0 CHECK (done >= 0),
    phase_started_at timestamptz NOT NULL,
    last_error text CHECK (last_error IS NULL OR length(last_error) <= 500),
    scan_mode text NOT NULL DEFAULT 'off' CHECK (scan_mode IN ('off','paper','paper+live')),
    live_mode text NOT NULL DEFAULT 'off' CHECK (live_mode IN ('off','exits_only','enabled')),
    seen_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, connection_id),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection
);

CREATE TABLE IF NOT EXISTS desk.discovery_scan (
    tenant_id uuid NOT NULL,
    scan_id uuid NOT NULL DEFAULT gen_random_uuid(),
    connection_id uuid NOT NULL,
    session_date date NOT NULL,
    policy_revision integer NOT NULL,
    policy jsonb NOT NULL,
    source_status jsonb NOT NULL,
    considered integer NOT NULL CHECK (considered >= 0),
    passed_filter integer NOT NULL CHECK (passed_filter >= 0),
    calibrated integer NOT NULL CHECK (calibrated >= 0),
    with_edge integer NOT NULL CHECK (with_edge >= 0),
    digest text NOT NULL CHECK (digest LIKE 'sha256:%'),
    finished_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, scan_id),
    UNIQUE (tenant_id, connection_id, session_date),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection
);

CREATE TABLE IF NOT EXISTS desk.discovery_candidate (
    tenant_id uuid NOT NULL,
    scan_id uuid NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    name text,
    origins text[] NOT NULL,
    rank integer NOT NULL CHECK (rank >= 1),
    state text NOT NULL CHECK (state IN ('eligible','skipped')),
    reason_code text,
    last_price numeric(24,8),
    prev_dollar_volume numeric(24,2),
    spread_bp numeric(12,4),
    calibration_id uuid,
    strategy_version_id text REFERENCES desk.strategy_version,
    score_bp numeric(12,4),
    ev_net numeric(24,2),
    es95 numeric(24,2),
    lower_bound numeric(24,2),
    valid_until timestamptz,
    PRIMARY KEY (tenant_id, scan_id, symbol),
    FOREIGN KEY (tenant_id, scan_id) REFERENCES desk.discovery_scan
);

CREATE TABLE IF NOT EXISTS desk.discovery_proposal (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    session_date date NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    reason_code text NOT NULL CHECK (reason_code IN ('news','sector','earnings','other')),
    proposed_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, connection_id, session_date, symbol),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection
);

CREATE TABLE IF NOT EXISTS desk.mandate_discovery (
    tenant_id uuid NOT NULL,
    mandate_id uuid NOT NULL,
    follow_discovery boolean NOT NULL DEFAULT false,
    updated_by uuid,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, mandate_id),
    FOREIGN KEY (tenant_id, mandate_id) REFERENCES desk.mandate
);

-- RLS and grants.
DO $$
DECLARE t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['discovery_policy','discovery_state','discovery_scan',
                             'discovery_candidate','discovery_proposal','mandate_discovery'] LOOP
        EXECUTE format('ALTER TABLE desk.%I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE desk.%I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('DROP POLICY IF EXISTS tenant_scope ON desk.%I', t);
        EXECUTE format('CREATE POLICY tenant_scope ON desk.%I
                            USING (tenant_id = desk.current_tenant())
                            WITH CHECK (tenant_id = desk.current_tenant())', t);
        EXECUTE format('REVOKE ALL ON desk.%I FROM PUBLIC', t);
        EXECUTE format('REVOKE ALL ON desk.%I FROM desk_api, desk_worker, desk_research', t);
    END LOOP;
END $$;

-- The worker adds and removes only its own rows: INSERT and DELETE, never UPDATE (so it can never
-- re-enable an owner-disabled symbol, and crates/storage/tests/market_data.rs role_grants_are_minimal
-- still holds), and the restrictive policies confine both to origin = 'discovery'. A discovery row
-- that leaves the watchlist is deleted, not disabled.
GRANT INSERT, DELETE ON desk.market_universe TO desk_worker;
DROP POLICY IF EXISTS worker_inserts_discovery ON desk.market_universe;
CREATE POLICY worker_inserts_discovery ON desk.market_universe AS RESTRICTIVE FOR INSERT TO desk_worker
    WITH CHECK (origin = 'discovery');
DROP POLICY IF EXISTS worker_deletes_discovery ON desk.market_universe;
CREATE POLICY worker_deletes_discovery ON desk.market_universe AS RESTRICTIVE FOR DELETE TO desk_worker
    USING (origin = 'discovery');

GRANT SELECT, INSERT, UPDATE ON desk.discovery_policy TO desk_api;
GRANT SELECT ON desk.discovery_policy TO desk_worker;
GRANT SELECT, INSERT, UPDATE ON desk.discovery_state TO desk_worker;
GRANT SELECT ON desk.discovery_state TO desk_api;
GRANT SELECT, INSERT ON desk.discovery_scan, desk.discovery_candidate TO desk_worker;
GRANT SELECT ON desk.discovery_scan, desk.discovery_candidate TO desk_api;
GRANT SELECT, INSERT ON desk.discovery_proposal TO desk_api;
GRANT SELECT ON desk.discovery_proposal TO desk_worker;
GRANT SELECT, INSERT, UPDATE ON desk.mandate_discovery TO desk_api;
GRANT SELECT ON desk.mandate_discovery TO desk_worker;
-- @migration 0036_spread_sample.sql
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
-- @migration 0038_daily_bars.sql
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
-- @migration 0037_exploration.sql
-- 0037: the paper-only exploration lane (docs/superpowers/specs/2026-12-03-finding-edge-design.md, 7;
-- owner decision X-1, 2026-12-03).
--
-- desk.mandate.exploration: a person switched this paper mandate to exploration with a typed
-- confirmation. The scan may then start a run for the best-ranked eligible pair without model
-- support; the entry still comes from the strategy's deterministic signal. Limits are enforced in
-- Rust at T1 (paper only, one open position, one entry a day, notional <= 200.00, 20 entries in
-- total, then the lane turns itself off).
--
-- lane: 'standard' | 'exploration' on runs, order intents and receipt revisions. An order intent
-- and a receipt revision take the lane of their run (BEFORE INSERT triggers), so no writer has to
-- name it. Exploration rows never count as evidence (calibration paper record, live-access step 2).
--
-- Never live: a live mandate, run, order intent or receipt can never carry exploration (the DB
-- CHECK is one of the four lock points; the others are the T1 gate EXPLORATION_NOT_PAPER, the
-- API 403 and the worker's send-time refusal).

ALTER TABLE desk.mandate ADD COLUMN IF NOT EXISTS exploration boolean NOT NULL DEFAULT false;
ALTER TABLE desk.mandate ADD COLUMN IF NOT EXISTS exploration_changed_by uuid;
ALTER TABLE desk.mandate ADD COLUMN IF NOT EXISTS exploration_changed_at timestamptz;
ALTER TABLE desk.mandate DROP CONSTRAINT IF EXISTS mandate_exploration_paper;
ALTER TABLE desk.mandate ADD CONSTRAINT mandate_exploration_paper
    CHECK (NOT exploration OR environment = 'paper');

ALTER TABLE desk.workflow_run ADD COLUMN IF NOT EXISTS lane text NOT NULL DEFAULT 'standard'
    CHECK (lane IN ('standard','exploration'));
ALTER TABLE desk.workflow_run DROP CONSTRAINT IF EXISTS workflow_run_exploration_paper;
ALTER TABLE desk.workflow_run ADD CONSTRAINT workflow_run_exploration_paper
    CHECK (lane = 'standard' OR environment = 'paper');

ALTER TABLE desk.order_intent ADD COLUMN IF NOT EXISTS lane text NOT NULL DEFAULT 'standard'
    CHECK (lane IN ('standard','exploration'));
ALTER TABLE desk.order_intent DROP CONSTRAINT IF EXISTS order_intent_exploration_paper;
ALTER TABLE desk.order_intent ADD CONSTRAINT order_intent_exploration_paper
    CHECK (lane = 'standard' OR environment = 'paper');

ALTER TABLE desk.receipt_revision ADD COLUMN IF NOT EXISTS lane text NOT NULL DEFAULT 'standard'
    CHECK (lane IN ('standard','exploration'));

-- The run's lane, stamped on insert. Invoker rights: RLS scopes the read to the row's tenant.
CREATE OR REPLACE FUNCTION desk.stamp_run_lane() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.run_id IS NOT NULL THEN
        NEW.lane := COALESCE(
            (SELECT r.lane FROM desk.workflow_run r
              WHERE r.tenant_id = NEW.tenant_id AND r.run_id = NEW.run_id),
            'standard');
    ELSE
        NEW.lane := 'standard';
    END IF;
    RETURN NEW;
END $$;

DROP TRIGGER IF EXISTS order_intent_lane ON desk.order_intent;
CREATE TRIGGER order_intent_lane BEFORE INSERT ON desk.order_intent
    FOR EACH ROW EXECUTE FUNCTION desk.stamp_run_lane();

DROP TRIGGER IF EXISTS receipt_revision_lane ON desk.receipt_revision;
CREATE TRIGGER receipt_revision_lane BEFORE INSERT ON desk.receipt_revision
    FOR EACH ROW EXECUTE FUNCTION desk.stamp_run_lane();
-- @migration 0039_overnight.sql
-- 0039: overnight execution on paper (docs/superpowers/specs/2026-12-03-overnight-paper-design.md,
-- slice N-P0; owner decisions ON-1..ON-5 taken as recommended, 2026-12-03).
--
-- Paper only. "Overnight" is carried by the run (workflow_run.hold_overnight, set when a run pins a
-- version whose manifest has session_rules.hold_overnight) and stamped on every order intent of that
-- run (BEFORE INSERT trigger, so no writer has to name it and reserve_entry stays unchanged). Both
-- columns carry a CHECK that refuses live: one of the four lock points; the others are the T1 gate
-- OVERNIGHT_NOT_PAPER, the API 403 and the worker's send-time refusal. Either flag may be set (the
-- run's when its proposal pins an overnight version), never cleared.
--
-- desk.run_session: one append-only row per regular session a held overnight run lives through.
-- Row 0 is the entry session; sessions held = rows - 1, recorded, never recomputed. A second session
-- needs a paper overnight run. The environment is stamped from the run, never taken from the writer.
--
-- desk.corporate_action / desk.corporate_action_read: the venue's corporate-action announcements
-- and, per symbol and New York date, the fact that the source was read (a clean read stores a read
-- row and no action row; a refused or empty read stores nothing, so the gate fails closed). The
-- Alpaca corporate-actions path and its coverage were never exercised against the real service.
-- Append-only: nobody holds UPDATE or DELETE.

ALTER TABLE desk.workflow_run ADD COLUMN IF NOT EXISTS hold_overnight boolean NOT NULL DEFAULT false;
ALTER TABLE desk.workflow_run DROP CONSTRAINT IF EXISTS workflow_run_overnight_paper;
ALTER TABLE desk.workflow_run ADD CONSTRAINT workflow_run_overnight_paper
    CHECK (NOT hold_overnight OR environment = 'paper');

ALTER TABLE desk.order_intent ADD COLUMN IF NOT EXISTS hold_overnight boolean NOT NULL DEFAULT false;
ALTER TABLE desk.order_intent DROP CONSTRAINT IF EXISTS order_intent_overnight_paper;
ALTER TABLE desk.order_intent ADD CONSTRAINT order_intent_overnight_paper
    CHECK (NOT hold_overnight OR environment = 'paper');

-- The run's flag, stamped on insert (a writer may set it, never clear it). Invoker rights: RLS
-- scopes the read to the row's tenant.
CREATE OR REPLACE FUNCTION desk.stamp_run_hold_overnight() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.run_id IS NOT NULL THEN
        NEW.hold_overnight := NEW.hold_overnight OR COALESCE(
            (SELECT r.hold_overnight FROM desk.workflow_run r
              WHERE r.tenant_id = NEW.tenant_id AND r.run_id = NEW.run_id),
            false);
    END IF;
    RETURN NEW;
END $$;

DROP TRIGGER IF EXISTS order_intent_hold_overnight ON desk.order_intent;
CREATE TRIGGER order_intent_hold_overnight BEFORE INSERT ON desk.order_intent
    FOR EACH ROW EXECUTE FUNCTION desk.stamp_run_hold_overnight();

CREATE OR REPLACE FUNCTION desk.hold_overnight_frozen() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.hold_overnight AND NOT NEW.hold_overnight THEN
        RAISE EXCEPTION 'hold_overnight is never cleared' USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION desk.hold_overnight_frozen() FROM PUBLIC;

DROP TRIGGER IF EXISTS workflow_run_hold_overnight_frozen ON desk.workflow_run;
CREATE TRIGGER workflow_run_hold_overnight_frozen BEFORE UPDATE OF hold_overnight ON desk.workflow_run
    FOR EACH ROW EXECUTE FUNCTION desk.hold_overnight_frozen();
DROP TRIGGER IF EXISTS order_intent_hold_overnight_frozen ON desk.order_intent;
CREATE TRIGGER order_intent_hold_overnight_frozen BEFORE UPDATE OF hold_overnight ON desk.order_intent
    FOR EACH ROW EXECUTE FUNCTION desk.hold_overnight_frozen();

CREATE TABLE IF NOT EXISTS desk.run_session (
    tenant_id uuid NOT NULL,
    run_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    session_no integer NOT NULL CHECK (session_no >= 0),
    session_date date NOT NULL,                 -- New York
    session_start timestamptz NOT NULL,         -- the regular open
    last_bar integer NOT NULL CHECK (last_bar BETWEEN 0 AND 389),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, run_id, session_no),
    UNIQUE (tenant_id, run_id, session_date),
    FOREIGN KEY (tenant_id, run_id) REFERENCES desk.workflow_run,
    CONSTRAINT run_session_overnight_paper CHECK (session_no = 0 OR environment = 'paper')
);

-- Environment from the run; a second session only for an overnight run.
CREATE OR REPLACE FUNCTION desk.stamp_run_session() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE r record;
BEGIN
    SELECT w.environment, w.hold_overnight INTO r FROM desk.workflow_run w
     WHERE w.tenant_id = NEW.tenant_id AND w.run_id = NEW.run_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'run % not found', NEW.run_id USING ERRCODE = 'foreign_key_violation';
    END IF;
    NEW.environment := r.environment;
    IF NEW.session_no > 0 AND NOT r.hold_overnight THEN
        RAISE EXCEPTION 'run % does not hold overnight', NEW.run_id USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;

DROP TRIGGER IF EXISTS run_session_stamp ON desk.run_session;
CREATE TRIGGER run_session_stamp BEFORE INSERT ON desk.run_session
    FOR EACH ROW EXECUTE FUNCTION desk.stamp_run_session();

CREATE TABLE IF NOT EXISTS desk.corporate_action (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    kind text NOT NULL CHECK (kind IN ('split','reverse_split','spin_off','merger','cash_dividend')),
    ex_date date NOT NULL,
    read_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, connection_id, symbol, kind, ex_date),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection
);

CREATE TABLE IF NOT EXISTS desk.corporate_action_read (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    read_on date NOT NULL,                      -- New York date of the read
    read_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, connection_id, symbol, read_on),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection
);

DO $$
DECLARE rel text;
BEGIN
    FOREACH rel IN ARRAY ARRAY['run_session','corporate_action','corporate_action_read'] LOOP
        EXECUTE format('ALTER TABLE desk.%I ENABLE ROW LEVEL SECURITY', rel);
        EXECUTE format('ALTER TABLE desk.%I FORCE ROW LEVEL SECURITY', rel);
        EXECUTE format('DROP POLICY IF EXISTS tenant_scope ON desk.%I', rel);
        EXECUTE format('CREATE POLICY tenant_scope ON desk.%I
            USING (tenant_id = desk.current_tenant())
            WITH CHECK (tenant_id = desk.current_tenant())', rel);
        EXECUTE format('REVOKE ALL ON desk.%I FROM PUBLIC', rel);
        EXECUTE format('REVOKE ALL ON desk.%I FROM desk_api, desk_worker, desk_research', rel);
        EXECUTE format('GRANT SELECT, INSERT ON desk.%I TO desk_worker', rel);
        EXECUTE format('GRANT SELECT ON desk.%I TO desk_api', rel);
    END LOOP;
END $$;
-- @migration 0040_lane_frozen.sql
-- 0040: a run's lane never changes after insert (invariants review of 0037). An exploration run
-- relabelled 'standard' would count as paper proof (live-access step 2) and as calibration
-- evidence; this refuses that update for every role.
CREATE OR REPLACE FUNCTION desk.refuse_lane_change() RETURNS trigger
    LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.lane IS DISTINCT FROM OLD.lane THEN
        RAISE EXCEPTION 'workflow_run.lane is fixed at insert' USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION desk.refuse_lane_change() FROM PUBLIC;

DROP TRIGGER IF EXISTS workflow_run_lane_frozen ON desk.workflow_run;
CREATE TRIGGER workflow_run_lane_frozen BEFORE UPDATE OF lane ON desk.workflow_run
    FOR EACH ROW EXECUTE FUNCTION desk.refuse_lane_change();
-- @migration 0041_fill_quality.sql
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
-- @migration 0042_pooled_calibration.sql
-- 0042: pooled calibration (docs/superpowers/specs/2026-12-03-finding-edge-design.md 5.3 and 9 row P,
-- decision D-P, 2026-12-03: paper only at first). One immutable, digested result for one daily
-- strategy version over a fixed, recorded group of symbols (calibration::pool, method calib-pd@1).
--
-- desk.pooled_calibration is apart from desk.calibration on purpose: no existing reader, no
-- calibration_event (approve_live) and no calibration_use can reach a pooled row, so a pooled
-- calibration can never score or approve a live run. Making one live-eligible needs a later
-- migration with its own person-written approval and a person's approval of the version.
-- `symbols` is the group (strictly ascending, enforced by calibration::pool); `label_group` = the
-- members joined by '+', which is the body's `symbol` and so part of the digest. `body` is the whole CalibrationBody as digested.
-- Written by the worker only, read by the API. Append-only: nobody holds UPDATE or DELETE.

CREATE TABLE IF NOT EXISTS desk.pooled_calibration (
    tenant_id uuid NOT NULL REFERENCES desk.tenant,
    calibration_id uuid NOT NULL DEFAULT gen_random_uuid(),
    digest text NOT NULL CHECK (digest LIKE 'sha256:%'),
    label text NOT NULL,                       -- 'cal-' || first 8 hex of the digest
    connection_id uuid NOT NULL,
    symbols text[] NOT NULL
        CHECK (cardinality(symbols) >= 2
               AND array_to_string(symbols, ',', '?')
                   ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?(,[A-Z]{1,5}([.][A-Z]{1,2})?)+$'),
    label_group text NOT NULL,
    strategy_version_id text NOT NULL REFERENCES desk.strategy_version,
    manifest_digest text NOT NULL CHECK (manifest_digest LIKE 'sha256:%'),
    method_version text NOT NULL CHECK (method_version = 'calib-pd@1'),
    data_to date NOT NULL,
    model_support boolean NOT NULL,
    valid_until timestamptz NOT NULL,
    body jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, calibration_id),
    UNIQUE (tenant_id, digest),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection,
    CHECK (label_group = array_to_string(symbols, '+')),
    CHECK (body->>'symbol' = label_group AND body->>'method_version' = method_version
           AND body->>'strategy_version_id' = strategy_version_id)
);
CREATE INDEX IF NOT EXISTS pooled_calibration_latest
    ON desk.pooled_calibration (tenant_id, strategy_version_id, label_group, data_to DESC, created_at DESC);

ALTER TABLE desk.pooled_calibration ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.pooled_calibration FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.pooled_calibration;
CREATE POLICY tenant_scope ON desk.pooled_calibration
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.pooled_calibration FROM PUBLIC;
REVOKE ALL ON desk.pooled_calibration FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.pooled_calibration TO desk_worker;
GRANT SELECT ON desk.pooled_calibration TO desk_api;
-- @migration 0043_selection_funnel.sql
-- 0043: selection funnel (Rust design §5, 20 DoD; plan 2026-12-04 W0/S1). One row per mandate,
-- symbol, session date and bar where the scan's verdict changed: a scan "no" with its per-pair
-- codes, or the candidate record of a run that did start (run_id set). `scan_key` is a plain
-- column: a review mandate reuses one day key across bars, so it cannot be the key.
-- `pairs` is the PairOutcome list, `inputs` the features, spread and quote age it saw (money as
-- Decimal strings). `codes_digest` = sha256 of the sorted `strategy_version:code` list plus
-- `qualified`; a row is written only when it differs from the latest one of that mandate, symbol
-- and session date. Append-only: the app roles hold SELECT and INSERT, never UPDATE or DELETE.
CREATE TABLE IF NOT EXISTS desk.selection_funnel (
    tenant_id uuid NOT NULL,
    funnel_id uuid NOT NULL DEFAULT gen_random_uuid(),
    mandate_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    symbol text NOT NULL,
    session_date date NOT NULL,
    bar integer NOT NULL CHECK (bar BETWEEN 0 AND 389),
    scan_key text NOT NULL,
    qualified boolean NOT NULL,
    reason_code text,
    pairs jsonb NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(pairs) = 'array'),
    inputs jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(inputs) = 'object'),
    codes_digest text NOT NULL CHECK (codes_digest LIKE 'sha256:%'),
    run_id uuid,
    as_of timestamptz NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, funnel_id),
    UNIQUE (tenant_id, mandate_id, symbol, session_date, bar),
    FOREIGN KEY (tenant_id, mandate_id) REFERENCES desk.mandate,
    FOREIGN KEY (tenant_id, account_id, environment) REFERENCES desk.account,
    FOREIGN KEY (tenant_id, run_id) REFERENCES desk.workflow_run
);
CREATE INDEX IF NOT EXISTS selection_funnel_by_account
    ON desk.selection_funnel (tenant_id, account_id, session_date DESC, symbol, bar);

ALTER TABLE desk.selection_funnel ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.selection_funnel FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.selection_funnel;
CREATE POLICY tenant_scope ON desk.selection_funnel
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.selection_funnel FROM PUBLIC;
REVOKE ALL ON desk.selection_funnel FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.selection_funnel TO desk_api, desk_worker;
-- @migration 0044_risk_decision.sql
-- 0044: risk decision (Rust design §7, 13; plan 2026-12-04 W0/S2). One row per sizing at a site
-- that writes a decision or a refusal (never a size preview), also when denied: the quantity,
-- the binding cap, every cap's quantity (`caps`: a JSON object of snake_case Binding name to
-- whole shares, e.g. {"cash":1999,"planned_loss":1000,"stress":400}), the sizing input (money as
-- Decimal strings) and the gate refusal if any. `risk_decision_id` is generated and is never put
-- in a trace event payload (seed-42 replays must stay identical). Append-only.
CREATE TABLE IF NOT EXISTS desk.risk_decision (
    tenant_id uuid NOT NULL,
    risk_decision_id uuid NOT NULL DEFAULT gen_random_uuid(),
    run_id uuid NOT NULL,
    decision_id uuid,
    authorized boolean NOT NULL,
    quantity bigint NOT NULL CHECK (quantity >= 0),
    binding text,
    caps jsonb NOT NULL CHECK (jsonb_typeof(caps) = 'object'),
    inputs jsonb NOT NULL CHECK (jsonb_typeof(inputs) = 'object'),
    gate_code text,
    gate_message text,
    policy_digest text NOT NULL,
    as_of timestamptz NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, risk_decision_id),
    FOREIGN KEY (tenant_id, run_id) REFERENCES desk.workflow_run,
    FOREIGN KEY (tenant_id, decision_id) REFERENCES desk.decision
);
CREATE INDEX IF NOT EXISTS risk_decision_by_decision
    ON desk.risk_decision (tenant_id, decision_id, recorded_at DESC);
CREATE INDEX IF NOT EXISTS risk_decision_by_run
    ON desk.risk_decision (tenant_id, run_id, recorded_at DESC);

ALTER TABLE desk.risk_decision ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.risk_decision FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.risk_decision;
CREATE POLICY tenant_scope ON desk.risk_decision
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.risk_decision FROM PUBLIC;
REVOKE ALL ON desk.risk_decision FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.risk_decision TO desk_api, desk_worker;
-- @migration 0045_missed_opportunity.sql
-- 0045: missed-opportunity ledger (Rust design §3B, 6, 8, 16E-13; plan 2026-12-04 W0/S3). One row
-- per entry intent that ended unsent, written where the expired or revoked entry is disposed of:
-- the last refusal code of its attempts, how many send attempts were held (`refusals`), the entry
-- cap (the decision's limit price), the mandate's slippage tolerance and the last quote seen
-- (NULL when there was none). Prices use the desk's numeric(24,8) money scale. Keyed on the
-- intent, so it is written once. Append-only.
CREATE TABLE IF NOT EXISTS desk.missed_opportunity (
    tenant_id uuid NOT NULL,
    intent_id uuid NOT NULL,
    run_id uuid NOT NULL,
    decision_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL,
    symbol text NOT NULL,
    code text NOT NULL
        CHECK (code IN ('SKIPPED_PRICE','STALE_DATA','BID_AT_STOP','ENTRY_EXPIRED')),
    entry_cap numeric(24,8) NOT NULL CHECK (entry_cap > 0),
    max_slippage_bp numeric(24,8) NOT NULL CHECK (max_slippage_bp >= 0),
    bid numeric(24,8),
    ask numeric(24,8),
    quote_at timestamptz,
    refusals integer NOT NULL CHECK (refusals >= 0),
    at timestamptz NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, intent_id),
    FOREIGN KEY (tenant_id, account_id, environment) REFERENCES desk.account,
    FOREIGN KEY (tenant_id, run_id) REFERENCES desk.workflow_run
);
CREATE INDEX IF NOT EXISTS missed_opportunity_by_account
    ON desk.missed_opportunity (tenant_id, account_id, at DESC);

ALTER TABLE desk.missed_opportunity ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.missed_opportunity FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.missed_opportunity;
CREATE POLICY tenant_scope ON desk.missed_opportunity
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.missed_opportunity FROM PUBLIC;
REVOKE ALL ON desk.missed_opportunity FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.missed_opportunity TO desk_api, desk_worker;
-- @migration 0046_position_command.sql
-- 0046: operator position commands, paper only (Rust design §16C, 16D, 16F, 16G; plan 2026-12-04
-- W0/S4). desk.position_command: one append-only row per accepted or refused command; the
-- environment CHECK keeps it paper (live episodes are 403 LIVE_DISABLED at the API, decision D4).
-- `requested_qty` / `requested_percent_bp` are the user's request (NULL when the action has none);
-- `accepted_start_qty` is the held quantity the command was accepted against and
-- `desired_residual_qty` what should remain once it completes (NULL for a refused command).
-- desk.position_command_event: append-only status rows per command. desk.position_episode gains
-- the controller (agent | human) and an epoch bumped by TakeControl / ResumeAuto, so a command or
-- agent exit issued under an older epoch is stale. Commands only ever reduce a position.
-- The command's foreign key names the episode's own account and environment, so the paper CHECK
-- below also holds for the episode: a command can never name a live episode.
ALTER TABLE desk.position_episode DROP CONSTRAINT IF EXISTS position_episode_book_key;
ALTER TABLE desk.position_episode ADD CONSTRAINT position_episode_book_key
    UNIQUE (tenant_id, episode_id, account_id, environment);

CREATE TABLE IF NOT EXISTS desk.position_command (
    tenant_id uuid NOT NULL,
    command_id uuid NOT NULL,
    episode_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL CHECK (environment = 'paper'),
    action text NOT NULL
        CHECK (action IN ('TakeProfitQty','TakeProfitPercent','CloseAll','TakeControl','ResumeAuto')),
    requested_qty bigint CHECK (requested_qty > 0),
    requested_percent_bp integer CHECK (requested_percent_bp BETWEEN 1 AND 10000),
    accepted_start_qty bigint CHECK (accepted_start_qty >= 0),
    desired_residual_qty bigint CHECK (desired_residual_qty >= 0),
    remainder_owner text NOT NULL CHECK (remainder_owner IN ('agent','human')),
    actor_user_id uuid NOT NULL,
    clicked_at timestamptz NOT NULL,
    accepted_at timestamptz,
    request_hash text NOT NULL,
    idempotency_key text NOT NULL,
    controller_epoch integer NOT NULL CHECK (controller_epoch >= 0),
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, command_id),
    UNIQUE (tenant_id, idempotency_key),
    FOREIGN KEY (tenant_id, episode_id, account_id, environment)
        REFERENCES desk.position_episode (tenant_id, episode_id, account_id, environment),
    FOREIGN KEY (tenant_id, account_id, environment) REFERENCES desk.account,
    CHECK (desired_residual_qty <= accepted_start_qty)
);
CREATE INDEX IF NOT EXISTS position_command_by_episode
    ON desk.position_command (tenant_id, episode_id, recorded_at DESC);

CREATE TABLE IF NOT EXISTS desk.position_command_event (
    tenant_id uuid NOT NULL,
    command_id uuid NOT NULL,
    seq integer NOT NULL CHECK (seq > 0),
    status text NOT NULL
        CHECK (status IN ('Accepted','Working','PartFilled','Completed','Expired','AlreadyFlat',
                          'Rejected','Reconciling')),
    detail jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(detail) = 'object'),
    at timestamptz NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, command_id, seq),
    FOREIGN KEY (tenant_id, command_id) REFERENCES desk.position_command
);

ALTER TABLE desk.position_episode ADD COLUMN IF NOT EXISTS controller text NOT NULL DEFAULT 'agent'
    CHECK (controller IN ('agent','human'));
ALTER TABLE desk.position_episode ADD COLUMN IF NOT EXISTS controller_epoch integer NOT NULL DEFAULT 0
    CHECK (controller_epoch >= 0);

ALTER TABLE desk.position_command ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.position_command FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.position_command;
CREATE POLICY tenant_scope ON desk.position_command
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());
ALTER TABLE desk.position_command_event ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.position_command_event FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.position_command_event;
CREATE POLICY tenant_scope ON desk.position_command_event
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.position_command, desk.position_command_event FROM PUBLIC;
REVOKE ALL ON desk.position_command, desk.position_command_event
    FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.position_command, desk.position_command_event TO desk_api, desk_worker;
-- @migration 0047_position_agent.sql
-- 0047: the paper position agent (Rust design §8A–8C; plan 2026-12-04 D2 b, P1).
-- desk.position_episode gains `position_generation`, bumped by a trigger whenever the held
-- quantity, the state, the pinned exit policy or the controller epoch changes (a fill, a raised
-- stop, a change of control). The agent's intent names the generation of the frame it decided on;
-- an older one is refused 409. Callers can never set the column: the trigger owns it.
-- desk.position_agent_intent: one append-only row per accepted agent exit intent (a queued sell or
-- a raised stop), keyed by the worker's idempotency key, so a repeat returns the same receipt.
-- Refusals store nothing. The episode foreign key names its own account and environment and the
-- environment CHECK keeps it paper: an intent can never name a live episode.
ALTER TABLE desk.position_episode ADD COLUMN IF NOT EXISTS position_generation bigint NOT NULL
    DEFAULT 0 CHECK (position_generation >= 0);

CREATE OR REPLACE FUNCTION desk.position_episode_generation() RETURNS trigger
LANGUAGE plpgsql SET search_path = desk, pg_temp AS $$
BEGIN
    NEW.position_generation := OLD.position_generation
        + CASE WHEN NEW.held_qty IS DISTINCT FROM OLD.held_qty
                 OR NEW.state IS DISTINCT FROM OLD.state
                 OR NEW.exit_policy IS DISTINCT FROM OLD.exit_policy
                 OR NEW.controller_epoch IS DISTINCT FROM OLD.controller_epoch
               THEN 1 ELSE 0 END;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION desk.position_episode_generation() FROM PUBLIC;

DROP TRIGGER IF EXISTS position_episode_generation ON desk.position_episode;
CREATE TRIGGER position_episode_generation
    BEFORE UPDATE ON desk.position_episode
    FOR EACH ROW EXECUTE FUNCTION desk.position_episode_generation();

CREATE TABLE IF NOT EXISTS desk.position_agent_intent (
    tenant_id uuid NOT NULL,
    idempotency_key text NOT NULL CHECK (length(idempotency_key) BETWEEN 1 AND 200),
    episode_id uuid NOT NULL,
    account_id uuid NOT NULL,
    environment desk.environment NOT NULL CHECK (environment = 'paper'),
    policy_id text NOT NULL
        CHECK (policy_id IN ('exit-all/v1','trim/v1','tighten-to-breakeven/v1')),
    fraction_bp integer CHECK (fraction_bp IN (2500, 5000, 7500)),
    position_generation bigint NOT NULL CHECK (position_generation >= 0),
    request_hash text NOT NULL,
    status text NOT NULL CHECK (status IN ('Queued','StopRaised')),
    intent_id uuid,
    quantity bigint CHECK (quantity > 0),
    stop_from numeric(18,2),
    stop_to numeric(18,2),
    reason text NOT NULL CHECK (length(reason) BETWEEN 1 AND 200),
    requested_at timestamptz NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, idempotency_key),
    FOREIGN KEY (tenant_id, episode_id, account_id, environment)
        REFERENCES desk.position_episode (tenant_id, episode_id, account_id, environment),
    CHECK ((status = 'Queued') = (intent_id IS NOT NULL AND quantity IS NOT NULL)),
    CHECK ((status = 'StopRaised') = (stop_from IS NOT NULL AND stop_to IS NOT NULL AND stop_to > stop_from))
);
CREATE INDEX IF NOT EXISTS position_agent_intent_by_episode
    ON desk.position_agent_intent (tenant_id, episode_id, recorded_at);

ALTER TABLE desk.position_agent_intent ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.position_agent_intent FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.position_agent_intent;
CREATE POLICY tenant_scope ON desk.position_agent_intent
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());

REVOKE ALL ON desk.position_agent_intent FROM PUBLIC;
REVOKE ALL ON desk.position_agent_intent FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.position_agent_intent TO desk_api, desk_worker;
-- @migration 0048_sector_map.sql
-- 0048: the person-kept sector map and the sector cap (plan 2026-12-04-rust-design-rebuild §2 D10 (a);
-- spec §7 "sector caps"). One row per symbol of the base list (`market::discovery::BASE_UNIVERSE`),
-- GICS sector names; the broad index funds, the bond fund and the gold fund have no GICS sector and
-- carry an explicit non-GICS bucket. Every row is a DRAFT (`reviewed_by` NULL): a person checks it,
-- and a later change is a new migration. A symbol with no row is its own sector.
--
-- Global reference data (no tenant column, so no RLS), read-only to the app roles. desk_mcp reads it
-- through the grants `.claude/mcp/postgres.sh` applies.

CREATE TABLE IF NOT EXISTS desk.sector_map (
    symbol text PRIMARY KEY CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    sector text NOT NULL CHECK (sector <> ''),
    source text NOT NULL CHECK (source <> ''),
    reviewed_by text NULL
);

INSERT INTO desk.sector_map (symbol, sector, source) VALUES
    ('SPY', 'Broad Index', 'draft 2026-12-03: not a GICS sector, unverified'),
    ('QQQ', 'Broad Index', 'draft 2026-12-03: not a GICS sector, unverified'),
    ('IWM', 'Broad Index', 'draft 2026-12-03: not a GICS sector, unverified'),
    ('DIA', 'Broad Index', 'draft 2026-12-03: not a GICS sector, unverified'),
    ('TLT', 'Fixed Income', 'draft 2026-12-03: not a GICS sector, unverified'),
    ('GLD', 'Commodities', 'draft 2026-12-03: not a GICS sector, unverified'),
    ('XLB', 'Materials', 'draft 2026-12-03: GICS sector of the fund''s index, unverified'),
    ('XLC', 'Communication Services', 'draft 2026-12-03: GICS sector of the fund''s index, unverified'),
    ('XLE', 'Energy', 'draft 2026-12-03: GICS sector of the fund''s index, unverified'),
    ('XLF', 'Financials', 'draft 2026-12-03: GICS sector of the fund''s index, unverified'),
    ('XLI', 'Industrials', 'draft 2026-12-03: GICS sector of the fund''s index, unverified'),
    ('XLK', 'Information Technology', 'draft 2026-12-03: GICS sector of the fund''s index, unverified'),
    ('XLP', 'Consumer Staples', 'draft 2026-12-03: GICS sector of the fund''s index, unverified'),
    ('XLRE', 'Real Estate', 'draft 2026-12-03: GICS sector of the fund''s index, unverified'),
    ('XLU', 'Utilities', 'draft 2026-12-03: GICS sector of the fund''s index, unverified'),
    ('XLV', 'Health Care', 'draft 2026-12-03: GICS sector of the fund''s index, unverified'),
    ('XLY', 'Consumer Discretionary', 'draft 2026-12-03: GICS sector of the fund''s index, unverified'),
    ('AAPL', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('ABBV', 'Health Care', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('ABT', 'Health Care', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('ACN', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('ADBE', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('AMAT', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('AMD', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('AMGN', 'Health Care', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('AMT', 'Real Estate', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('AMZN', 'Consumer Discretionary', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('ANET', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('AVGO', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('AXP', 'Financials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('BA', 'Industrials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('BAC', 'Financials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('BKNG', 'Consumer Discretionary', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('BLK', 'Financials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('BMY', 'Health Care', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('BRK.B', 'Financials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('C', 'Financials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('CAT', 'Industrials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('CMCSA', 'Communication Services', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('COF', 'Financials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('COP', 'Energy', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('COST', 'Consumer Staples', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('CRM', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('CSCO', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('CVX', 'Energy', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('DE', 'Industrials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('DHR', 'Health Care', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('DIS', 'Communication Services', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('GE', 'Industrials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('GEV', 'Industrials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('GILD', 'Health Care', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('GOOGL', 'Communication Services', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('GS', 'Financials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('HD', 'Consumer Discretionary', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('IBM', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('INTC', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('INTU', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('ISRG', 'Health Care', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('JNJ', 'Health Care', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('JPM', 'Financials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('KO', 'Consumer Staples', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('LIN', 'Materials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('LLY', 'Health Care', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('LOW', 'Consumer Discretionary', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('LRCX', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('MA', 'Financials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('MCD', 'Consumer Discretionary', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('MDT', 'Health Care', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('META', 'Communication Services', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('MRK', 'Health Care', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('MS', 'Financials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('MSFT', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('MU', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('NEE', 'Utilities', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('NFLX', 'Communication Services', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('NOW', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('NVDA', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('ORCL', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('PANW', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('PEP', 'Consumer Staples', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('PFE', 'Health Care', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('PG', 'Consumer Staples', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('PLTR', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('PM', 'Consumer Staples', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('QCOM', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('RTX', 'Industrials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('SCHW', 'Financials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('T', 'Communication Services', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('TMO', 'Health Care', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('TMUS', 'Communication Services', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('TSLA', 'Consumer Discretionary', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('TXN', 'Information Technology', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('UBER', 'Industrials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('UNH', 'Health Care', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('UNP', 'Industrials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('V', 'Financials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('VZ', 'Communication Services', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('WFC', 'Financials', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('WMT', 'Consumer Staples', 'draft 2026-12-03: GICS sector from recall, unverified'),
    ('XOM', 'Energy', 'draft 2026-12-03: GICS sector from recall, unverified')
ON CONFLICT (symbol) DO NOTHING;

REVOKE ALL ON desk.sector_map FROM PUBLIC;
REVOKE ALL ON desk.sector_map FROM desk_api, desk_worker, desk_research;
GRANT SELECT ON desk.sector_map TO desk_api, desk_worker;
-- @migration 0049_spread_recheck.sql
-- 0049: intraday spread re-checks (docs/superpowers/specs/2026-12-04-intraday-spread-recheck-design.md;
-- owner request 2026-12-04, option A).
--
-- During a paper connection's session the account worker re-measures the spread of the day's
-- SPREAD_WIDE candidates on the last hour of quotes, at most once per slot (minutes after midnight
-- New York time). The next day's discovery scan reads the newest measurement of the most recent
-- earlier session: a spread at most max_spread_bp lifts SPREAD_WIDE and ranks the symbol first for
-- the new-symbol cap. Calibration costs and the run-time spread gate do not read this table.
--
-- Append-only: the worker inserts and reads, the API reads; nobody updates or deletes.

CREATE TABLE IF NOT EXISTS desk.discovery_spread_recheck (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    session_date date NOT NULL,
    slot smallint NOT NULL CHECK (slot BETWEEN 0 AND 1439),
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    checked_at timestamptz NOT NULL,
    spread_bp numeric(12,4) CHECK (spread_bp IS NULL OR spread_bp >= 0),
    samples integer NOT NULL CHECK (samples >= 0),
    passed boolean NOT NULL,
    PRIMARY KEY (tenant_id, connection_id, session_date, slot, symbol),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection,
    -- A pass needs a measurement.
    CHECK (NOT passed OR spread_bp IS NOT NULL)
);

ALTER TABLE desk.discovery_spread_recheck ENABLE ROW LEVEL SECURITY;
ALTER TABLE desk.discovery_spread_recheck FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_scope ON desk.discovery_spread_recheck;
CREATE POLICY tenant_scope ON desk.discovery_spread_recheck
    USING (tenant_id = desk.current_tenant())
    WITH CHECK (tenant_id = desk.current_tenant());
REVOKE ALL ON desk.discovery_spread_recheck FROM PUBLIC;
REVOKE ALL ON desk.discovery_spread_recheck FROM desk_api, desk_worker, desk_research;
GRANT SELECT, INSERT ON desk.discovery_spread_recheck TO desk_worker;
GRANT SELECT ON desk.discovery_spread_recheck TO desk_api;
