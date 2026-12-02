export PATH := $(HOME)/.cargo/bin:$(PATH)
export DATABASE_URL ?= postgres://localhost:5432/desk_dev
export DESK_FIXTURES_DIR ?= $(CURDIR)/fixtures
export DESK_STRATEGIES_DIR ?= $(CURDIR)/strategies

.PHONY: release-features dev-db check test-rust test-py test-web contracts ci

dev-db:
	scripts/dev-db.sh
check:
	cargo check --workspace --locked
# Heavy: the whole workspace. This is the documented `make ci` step; use `cargo test -p <crate>`
# while working, and run this only when you are the sole builder.
test-rust:
	cargo test --workspace --locked
test-py:
	cd services/research-worker && uv run --frozen pytest
test-web:
	cd apps/desk-web && pnpm test && pnpm typecheck
contracts:
	python3 tests/contract/validate_contracts.py
ci: contracts release-features check test-rust test-py test-web
release-features:
	scripts/check-release-features.sh
