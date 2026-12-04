# Test vectors

Golden values the code asserts against. Don't re-derive them in a test.

## `PINNED_FROM_IMPL`

Some Ennead_8 values can only come from the implementation: canonical digests over server-built
objects. These are marked with the literal string `PINNED_FROM_IMPL`. Every other number in those
files is derived by hand from the fixture.

| File | Pinned fields |
|---|---|
| `earnings-session-t2.json` | `expected.snapshot_digest`, `expected.ranking_id`, `expected.proposal_digest`, `expected.economic_digest` |
| `plan-negotiation.json` | `points[].terms_digest`, `crew.terms_digest`, `crew_terms_digest` |
| `room.json` | `target2_cases.snapshots[bar 20].plan_revisions[1].text` (the @5 Plan v2 wording) |

**Rule.** The first green run of the owning slice records each value: A3 for storage and the t2
fixture, A2b for `crates/risk`. The value then replaces the placeholder in the same change. After
that it is frozen, so a later change that moves it is a regression unless the change is intended
and announced.

**Tests.** A test that reads a pinned field must fail while the field still holds
`PINNED_FROM_IMPL`. It must not skip silently. `tests/contract/validate_contracts.py` swaps a dummy
digest in for the placeholder only to check the shape against the schema.

## Read-only vectors

- `earnings-session.json` (@3) is never edited. `fixtures/earnings-session/session.json` must stay
  byte-identical to it.
- The `canonical_digest` section of `numeric.json` is never edited.

Ennead_8 additions are additive: new files, a `target2_cases` key in `room.json`, and `@5` rows plus
`expected_selected_t2` in `numeric.json#scoring`.

`rust-design.json` (2026-12-04): the golden numbers of the Rust technical design (sizing caps and binding, target split, operator commands, scenario cash, win-rate bound). Additive; plan `docs/superpowers/plans/2026-12-04-rust-design-rebuild.md` §5.
