# Contributing

Thanks for helping. This is trading software: a small mistake can lose real money, so the bar for tests and review is high, and the rules below are checked by CI.

## The short version

1. Fork the repo and create a branch from `main` in your fork.
2. Make one focused change, with tests.
3. Run the checks for the areas you touched (table below).
4. Open a pull request against `main` and fill in the template.
5. CI must pass ("CI ok") and a maintainer must approve. Maintainers merge.

`main` is the only long-lived branch. There are no release or develop branches; releases are tags on `main`.

## Set up

You need Rust (stable, from `rust-toolchain.toml`), PostgreSQL 16, Node 25 with pnpm, and Python 3.13 with uv. The [run-locally guide](apps/docs/content/docs/getting-started/run-locally.mdx) has the details, and `make dev-db` creates the local database and app roles.

Turn on the git hook once per clone. It refuses secrets files and checks formatting of the files you stage:

```bash
git config core.hooksPath .githooks
```

## Checks

CI runs all of these on every pull request. Locally, run the ones for what you changed:

| You changed | Run |
|---|---|
| Rust (`crates/`, `services/desk-api`, `services/account-worker`, `apps/deskctl`) | `cargo fmt --all`, `cargo clippy -p <crate> --all-targets --locked -- -D warnings`, `cargo test -p <crate> --locked` |
| Database migrations | `cargo test -p storage --locked` |
| End-to-end behaviour | `cargo test -p acceptance --locked` |
| Research worker (`services/research-worker`) | `uv run --frozen ruff format . && uv run --frozen ruff check . && uv run --frozen mypy src && uv run --frozen pytest` |
| Web app (`apps/desk-web`) | `pnpm typecheck && pnpm test`, and for UI changes `pnpm exec playwright test --project=normalizer --project=structure` |
| Contracts (`contracts/`) | `make contracts`, then `scripts/gen-contract-types.sh`, and commit the regenerated types |
| Docs (`apps/docs`) | `pnpm build` |
| Everything | `make ci` |

Database tests need PostgreSQL running and `DATABASE_URL` set (see the Makefile).

## Rules the code must keep

[CLAUDE.md](CLAUDE.md) lists them in full; these are the ones reviews check first:

- **Money is Decimal.** Never `f64`, `float` or a JS `number` for money, prices or quantities.
- **Determinism.** Pure crates take time as a parameter and never read the wall clock.
- **Tenancy.** Every private table goes through row-level security; tests run as the app roles, not the superuser.
- **Ledger.** Each fill is booked once; postings balance.
- **A model's text never advances a trade.** Agents propose; deterministic Rust decides, sizes and executes.
- **Live trading stays gated.** Never remove or loosen a live gate. Pull requests that touch live routing get the `live-trading` label and extra review.
- **Contracts first.** Code conforms to `contracts/`. Change a contract on purpose, in its own commit, and say so in the pull request.
- Every existing migration, `docs/requirements/` and the Ennead reference files are frozen. For a schema change, add a new migration with the next free number.
- Don't edit lock files by hand; dependency updates come through Dependabot or a dedicated pull request.

## Commits and pull requests

- Write the subject as `Area: what changed`, in plain words, for example `Desk: market times in New York time`.
- One logical change per commit, and keep pull requests small enough to review in one sitting.
- Say how you tested it, with the commands and counts.
- Never commit keys, tokens, `deploy/.env` or anything under `deploy/secrets/`.
- Label the pull request (`feature`, `bug`, `docs`, `breaking`, `live-trading`, `security`): the release notes are grouped by label.

## Releases (maintainers)

Releases follow semantic versioning. Tag a commit on `main` and push the tag:

```bash
git tag -a v0.4.0 -m "v0.4.0" && git push origin v0.4.0
```

The release workflow runs the full CI again and publishes a GitHub Release with notes generated from the merged pull requests. A tag with a suffix (`v0.4.0-rc.1`) is published as a pre-release.

## Security

Report vulnerabilities privately; see [SECURITY.md](SECURITY.md).
