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
