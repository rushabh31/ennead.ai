-- Every closed Market (non-fixture) paper trade, from its latest final receipt. Run as the database owner:
--   psql -h localhost -d desk_paper_evidence -f scripts/real-run/evidence.sql   (or scripts/real-run/evidence.py)
-- Money columns are the receipt's 2 dp strings. allocated = llm_allocated + other_allocated; llm_total already
-- includes llm_allocated, so net = gross - fees - llm_total - other_allocated. A run that never filled is no trade.
-- lane 'exploration' trades without model support and is never evidence of edge (receipt.v1.json#/properties/lane).
WITH receipt AS (
    SELECT DISTINCT ON (tenant_id, run_id) tenant_id, run_id, body
      FROM desk.receipt_revision
     WHERE status = 'final'
     ORDER BY tenant_id, run_id, revision DESC
), entry AS (
    SELECT i.tenant_id, i.run_id,
           sum(i.quantity) FILTER (WHERE i.parent_intent_id IS NULL) AS planned,
           coalesce(sum(f.qty), 0) AS filled
      FROM desk.order_intent i
      CROSS JOIN LATERAL (
          SELECT sum(e.quantity) AS qty FROM desk.execution e
           WHERE (e.tenant_id, e.account_id, e.environment, e.intent_id) = (i.tenant_id, i.account_id, i.environment, i.intent_id)
             AND e.status = 'active') f
     WHERE i.kind = 'entry'
     GROUP BY i.tenant_id, i.run_id
)
SELECT w.display_id AS run,
       r.body->>'strategy_version' AS strategy,
       w.lane,
       cu.calibration_id AS calibration,
       w.market_symbol AS symbol,
       en.filled || '/' || en.planned AS qty_filled_planned,
       r.body->>'gross_realized' AS gross,
       r.body->>'broker_fees' AS fees,
       r.body->>'llm_total' AS llm_total,
       (coalesce((r.body->>'llm_allocated')::numeric, 0) + coalesce((r.body->>'other_allocated')::numeric, 0))::text AS allocated,
       r.body->>'net_contribution' AS net,
       r.body->>'execution_source' AS source,
       pe.opened_at AS opened,
       pe.closed_at AS closed
  FROM desk.workflow_run w
  JOIN receipt r ON (r.tenant_id, r.run_id) = (w.tenant_id, w.run_id)
  LEFT JOIN entry en ON (en.tenant_id, en.run_id) = (w.tenant_id, w.run_id)
  LEFT JOIN desk.position_episode pe ON (pe.tenant_id, pe.run_id) = (w.tenant_id, w.run_id)
  LEFT JOIN desk.calibration_use cu ON (cu.tenant_id, cu.run_id) = (w.tenant_id, w.run_id)
 WHERE w.run_source = 'market' AND w.environment = 'paper' AND w.status = 'Closed' AND en.filled > 0
 ORDER BY pe.closed_at NULLS LAST, w.display_id;
