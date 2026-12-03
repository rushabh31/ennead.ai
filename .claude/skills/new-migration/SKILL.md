---
name: new-migration
description: Add a PostgreSQL schema migration (the next free number) that keeps RLS, role grants, append-only rules and the live-trading lock intact. Use when a table, column, index, function or grant must change.
disable-model-invocation: true
---

# Add a migration

Every existing migration is frozen: installs store each applied file's checksum, so changing one breaks them ("migration N was previously applied but has been modified"). Every change is a new file `db/migrations/NNNN_<snake_name>.sql`, where NNNN is the next free number after `ls db/migrations`.

## Checklist for the SQL
- [ ] **New private table:** a `tenant_id uuid NOT NULL` column, `ALTER TABLE … ENABLE ROW LEVEL SECURITY; ALTER TABLE … FORCE ROW LEVEL SECURITY;` and `CREATE POLICY tenant_scope … USING (tenant_id = desk.current_tenant()) WITH CHECK (tenant_id = desk.current_tenant())`. This mirrors the RLS loop in `0006_experience_billing.sql`, which covers only the tables listed there, so new tables need their own statements.
- [ ] **Grants:** grant only what each role needs (`desk_api`, `desk_worker`, `desk_research`). App roles never get UPDATE/DELETE on append-only tables (`activity`, `trace_event`, `pause_event`, `journal_transaction`, `posting`, `lot_match`).
- [ ] **Money columns:** `numeric` with an explicit scale, never `float`/`double precision`/`real`.
- [ ] **Never weaken** the live-trading CHECK on `desk.account` or any ledger balance trigger.
- [ ] **Idempotent where reasonable** (`IF NOT EXISTS`). No data-destroying statements without the user's explicit OK.
- [ ] **SECURITY DEFINER functions** return IDs only and `SET search_path` explicitly.
- [ ] **Mirror it in `contracts/db/schema.sql`** only if you own contracts this wave (see `docs/superpowers/plans/ownership.md`). Otherwise report `CONTRACT ISSUE`.

## Test it
1. Add or extend a `#[sqlx::test(migrator = "storage::MIGRATOR")]` test that runs as the app role and proves: tenant A can't see tenant B's rows, and forbidden writes fail.
2. `cargo test -p storage --locked`
3. Don't apply it to `desk_dev` yourself. `make dev-db` drops the shared DB. Tell the user it's ready to apply.
