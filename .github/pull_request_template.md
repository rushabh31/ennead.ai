## What and why

<!-- One or two sentences: what changes for a user or a developer, and why. Link the issue: Fixes #123 -->

## How it was checked

<!-- The commands you ran and their counts, e.g. `cargo test -p risk --locked`: 47 passed -->

## Checklist

- [ ] CI passes (`make ci` locally if you can, or the per-area commands in CONTRIBUTING.md).
- [ ] New logic has a test; a reducer, gate, scorer or ledger change has a failing test first.
- [ ] Money, prices and quantities stay Decimal (no `f64`, `float` or JS `number`).
- [ ] No change to `contracts/`, frozen migrations or `docs/requirements/` without saying so here.
- [ ] Nothing here loosens a live-trading gate. If it touches live routing, say so and add the `live-trading` label.
- [ ] No secrets, keys, `deploy/.env` or `deploy/secrets/` in the diff.
