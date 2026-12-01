---
name: contract-change
description: Safely change a shared contract in contracts/ (OpenAPI, AsyncAPI, JSON Schema, test vectors, reference DDL) and propagate it to generated TS types, Python models, Rust DTOs and tests. Use when an API shape, event payload, schema or golden vector must change.
disable-model-invocation: true
---

# Change a shared contract

Contracts are frozen for parallel work. Only the lead (Wave 0/1) or task I (Wave 2, additive fixes only, announced) changes them. Check `docs/superpowers/plans/ownership.md` before you start, and stop if you don't own `contracts/**` right now.

## Steps
1. **State the change in one line**: file, JSON pointer, before and after, and why. Prefer **additive** changes (a new optional field, a new enum value at the end). Never rename or remove fields others consume.
2. **Find consumers** before editing:
   ```bash
   grep -rn "<field-or-schema-name>" crates services apps tests --include='*.rs' --include='*.py' --include='*.ts' --include='*.tsx' | grep -v node_modules
   ```
3. **Edit the contract.** Keep `defs.v1.json#/$defs/Decimal` for any money, price or quantity (always a string, never a number).
4. **Validate**: `make contracts`.
5. **Regenerate types**: `scripts/gen-contract-types.sh` (rewrites `apps/desk-web/src/api/schema.d.ts` and checks the Python models import).
6. **Update the hand-written mirrors** that must match: Rust DTOs (`crates/domain`, `crates/storage/tests/dto_examples.rs`), Python `services/research-worker/src/research_worker/models.py`, and the examples in `contracts/examples/`.
7. **If a test vector changed**, re-run every test that asserts against it and confirm the new golden values come from the spec, not from current code output.
8. Run the `verify` skill on everything touched.
9. Announce the change: one line in the final report, `CONTRACT CHANGE: <file>#<pointer>: <summary> (additive|breaking)`.
