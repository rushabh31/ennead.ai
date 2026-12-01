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

