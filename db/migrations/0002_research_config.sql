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

