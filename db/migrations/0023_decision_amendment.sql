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
