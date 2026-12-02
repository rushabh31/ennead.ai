-- Round 3, R-C 6: the books that must be append-only are, in the database and not only in the code.
-- 0006 granted INSERT, UPDATE on every table to desk_api and desk_worker and revoked UPDATE only on
-- some. No code path updates a receipt revision, an execution, an approval or an inbox row (checked
-- over every UPDATE statement of crates/, services/ and db/; the only UPDATEs of these tables are in
-- tests, which run as the table owner). A correction is a new row.
--
-- desk.dispatch_attempt is written in two steps by the worker (`dispatch::finish_attempt` and the
-- in-flight recovery): it is inserted `in_flight`, then its outcome is recorded. That is all that
-- may change, so UPDATE stays only on those columns; its identity (account, intent, command,
-- attempt, writer epoch, client order id, start time) is immutable.
REVOKE UPDATE ON desk.receipt_revision, desk.execution, desk.approval, desk.inbox
    FROM desk_api, desk_worker;

REVOKE UPDATE ON desk.dispatch_attempt FROM desk_api, desk_worker;
GRANT UPDATE (outcome, native_order_id, native_status, response_digest, completed_at)
    ON desk.dispatch_attempt TO desk_worker;
