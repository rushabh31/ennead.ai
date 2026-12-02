# L3 audit: credentials, deployment, operator controls (2026-12-01)

Alpaca live has never been run against the real service. Nothing here widens a gate, and there is still no CLI or agent path to unlock.

## Already in place
- **Live keys:** Docker secret files (`deploy/compose.live.yaml:16-25,85-88`). An unset file mounts `/dev/null`, so it fails closed. The DB holds only a `vault:` ref. `secrets/` is gitignored, and `.dockerignore` is an allow-list.
- **Redaction:** `Debug` redaction at `crates/brokers/src/alpaca.rs:150,207` and `services/desk-api/src/config.rs:24`. The worker refuses a live key id equal to the paper one (`services/account-worker/src/lib.rs:258`).
- **Research worker:** no secrets, internal network only, no DB grant on `live_access`, and its service token is refused on live routes.
- **GO LIVE:** read-only `GET /v2/account` and `/configurations`; requires USD, ACTIVE and no_shorting.
- **Revoke:** exists (API and UI). Exits still route after revoke or expiry.
- **Limits:** live capital cap and daily-loss cap (`crates/storage/src/limits.rs:789,803`). The live venue break blocks entries and lets exits through.

## BLOCKER
1. **Health report:** `routes/admin.rs:126,136` hard-codes `mode: paper` and `egress.live: disabled`. Build a `live` block (operator_enabled, live_ready, blocked_reason, authority_expires_at, revoked_at, worker_healthy, venue_break). Add a doctor row that fails when the flag is on and either the worker is unhealthy or a venue break is open. Tests: `health_report_reflects_live_flag_and_venue_break`, `doctor_fails_when_live_worker_missing`.
2. **`deskctl live-check` preflight**, run only by the operator.
   - Prints first that it contacts Alpaca LIVE read-only (GET only, no order).
   - Checks the flag on the API and the worker, migrations, the key files, that live and paper key ids differ, account ACTIVE/USD/no_shorting, and that the worker lease is fresh.
   - Never prints the key. Exit code 0 when ready, otherwise non-zero naming the first failure.
   - Tests (wiremock, strict GET): `live_check_only_issues_get_requests`, `live_check_refuses_without_flag`, `live_check_never_prints_secret`, `live_check_reports_inactive_account`.
3. **Live book degraded banner:** when the venue break is open or the worker lease is stale, show "Live venue not ready: new entries blocked; stops and exits still route". Tests: `live_book_shows_venue_break_banner`, `live_book_shows_worker_stale_banner`.

## MAJOR
4. **`deskctl live revoke --reason`:** uses the owner connection and calls `live_access::revoke_idem`. It cannot unlock or change limits. Tests: `deskctl_live_revoke_locks_and_keeps_exits`, `deskctl_has_no_unlock_command`.
5. **Live worker healthcheck** in compose.live.yaml (`deskctl worker-health --gateway alpaca-live`). Test: `worker_health_fails_on_expired_lease`.
6. **Runbook `docs/runbooks/live.md`:** before you start, first-time setup, preflight, start, GO LIVE, first small order, monitoring, incident, rotation, turning live off.
7. **Key rotation:** document it and add the test `worker_refuses_keys_for_a_different_live_account`.

## MINOR
8. The unlock error must not echo credentials: `unlock_error_does_not_echo_credentials`.
9. Optional `max_position_usd` (tighten only): `live_entry_refused_over_max_position`.
10. The API holds live secrets for its lifetime; document it as accepted.
11. `deskctl breaks` should include the live account.
