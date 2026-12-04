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
