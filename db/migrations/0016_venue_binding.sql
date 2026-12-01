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
