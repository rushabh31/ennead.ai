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
