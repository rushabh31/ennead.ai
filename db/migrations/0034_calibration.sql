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
