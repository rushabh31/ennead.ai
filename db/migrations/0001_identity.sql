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

