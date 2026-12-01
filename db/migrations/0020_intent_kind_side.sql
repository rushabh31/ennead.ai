-- 0020: an order intent's kind and side agree (task FIX2-EXEC, V-4).
--
-- The desk is long only: an entry buys, and a protective stop, an exit or a flatten sells. The
-- worker reads what a command does to risk from kind and side together, and the live entry guard
-- (0017) keys on kind = 'entry'; a sell entry or a non-entry buy would be read differently by the
-- two. Added NOT VALID then validated, so the existing rows are checked without a long lock.
ALTER TABLE desk.order_intent DROP CONSTRAINT IF EXISTS order_intent_kind_side;
ALTER TABLE desk.order_intent ADD CONSTRAINT order_intent_kind_side
    CHECK ((kind = 'entry') = (side = 'buy')) NOT VALID;
ALTER TABLE desk.order_intent VALIDATE CONSTRAINT order_intent_kind_side;
