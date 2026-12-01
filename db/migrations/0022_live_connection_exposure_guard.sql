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
