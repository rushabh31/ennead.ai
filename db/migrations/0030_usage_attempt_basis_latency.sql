-- 0030: bounded life of a pending usage attempt, and the observed latency (R-F F10, F13; round 3).
--
-- cost_basis: NULL for an attempt priced from the provider's report or the price table.
--   'upper_bound'            the billing stayed unknown (a timeout, or a route with no price, on a
--                            provider with no cost lookup), so the reconciler settled the attempt
--                            as final at its reserved max_cost. Unknown billing is never zero.
--   'upper_bound_corrected'  a later real figure replaced that upper bound (once).
-- observed_latency_ms: the wall time of the provider call as the worker measured it. It was
--   accepted by settleUsageAttempt and dropped.
ALTER TABLE desk.usage_attempt
    ADD COLUMN IF NOT EXISTS cost_basis text
        CHECK (cost_basis IS NULL OR cost_basis IN ('upper_bound','upper_bound_corrected')),
    ADD COLUMN IF NOT EXISTS observed_latency_ms bigint
        CHECK (observed_latency_ms IS NULL OR observed_latency_ms >= 0);
