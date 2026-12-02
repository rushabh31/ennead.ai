-- The team in the trade (docs/superpowers/specs/2026-12-01-team-in-trade.md): `requestRunExit`
-- runs in desk-api and queues the supervisor's own exit order. The protection sizing it shares
-- with the supervisor reads the account worker's venue comparison, so desk_api may read it.
-- Read only; the table stays RLS-scoped and written by desk_worker alone.
GRANT SELECT ON desk.venue_comparison TO desk_api;
